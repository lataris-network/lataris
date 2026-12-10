//! The JSON-RPC client against a canned HTTP responder in this process (no node, no wallet service):
//! cookie auth and its re-read after a 401, error answers, batches, transport failures, and the typed
//! node and wallet clients' checks on what they send and what they read.

#![allow(clippy::expect_used, clippy::indexing_slicing)] // test helpers outside #[test] fns

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lataris_sdk::{
    ActiveVersions, AddressKind, AmountInput, CredentialSource, Credentials, Error, InvoiceRequest,
    InvoiceState, JsonRpcClient, Network, NodeAddressCheck, NodeClient, RpcErrorKind, SendRequest,
    SpendOptions, WalletClient, encode_address,
};
use serde_json::{Value, json};

/// One request as the responder saw it.
#[derive(Clone, Debug)]
struct Recorded {
    headers: HashMap<String, String>,
    body: Value,
}

impl Recorded {
    fn method(&self) -> &str {
        self.body["method"].as_str().unwrap_or_default()
    }

    fn auth(&self) -> Option<&str> {
        self.headers.get("authorization").map(String::as_str)
    }
}

/// What the responder does with a request.
enum Answer {
    /// Status and body.
    Send(u16, String),
    /// Nothing, for longer than any client here waits.
    Silence,
}

type Handler = dyn Fn(&Recorded, usize) -> Answer + Send + Sync;

struct Canned {
    url: String,
    seen: Arc<Mutex<Vec<Recorded>>>,
}

impl Canned {
    fn seen(&self) -> Vec<Recorded> {
        self.seen.lock().expect("lock").clone()
    }
}

fn read_request(stream: &mut TcpStream) -> Option<Recorded> {
    let mut reader = BufReader::new(stream);
    let mut headers = HashMap::new();
    let mut line = String::new();
    reader.read_line(&mut line).ok()?; // request line
    loop {
        line.clear();
        reader.read_line(&mut line).ok()?;
        let l = line.trim_end();
        if l.is_empty() {
            break;
        }
        let (k, v) = l.split_once(':')?;
        headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
    }
    let mut body = Vec::new();
    if let Some(n) = headers.get("content-length") {
        body.resize(n.parse().ok()?, 0);
        reader.read_exact(&mut body).ok()?;
    } else if headers
        .get("transfer-encoding")
        .is_some_and(|t| t.contains("chunked"))
    {
        loop {
            line.clear();
            reader.read_line(&mut line).ok()?;
            let size = usize::from_str_radix(line.trim(), 16).ok()?;
            let mut chunk = vec![0; size + 2];
            reader.read_exact(&mut chunk).ok()?;
            if size == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..size]);
        }
    }
    let body = serde_json::from_slice(&body).unwrap_or(Value::Null);
    Some(Recorded { headers, body })
}

/// A responder on a free loopback port, answering each request with `handler`.
fn serve(handler: impl Fn(&Recorded, usize) -> Answer + Send + Sync + 'static) -> Canned {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("http://{}/", listener.local_addr().expect("addr"));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&seen);
    let handler: Arc<Handler> = Arc::new(handler);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let Some(req) = read_request(&mut stream) else {
                continue;
            };
            let n = {
                let mut log = log.lock().expect("lock");
                log.push(req.clone());
                log.len() - 1
            };
            match handler(&req, n) {
                Answer::Send(status, body) => {
                    let head = format!(
                        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\n\
                         Content-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(head.as_bytes());
                    let _ = stream.write_all(body.as_bytes());
                }
                Answer::Silence => {
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_secs(3));
                        drop(stream);
                    });
                }
            }
        }
    });
    Canned { url, seen }
}

fn result(req: &Recorded, result: &Value) -> Answer {
    Answer::Send(
        200,
        json!({"jsonrpc": "2.0", "id": req.body["id"], "result": result}).to_string(),
    )
}

fn failure(req: &Recorded, code: i64, message: &str) -> Answer {
    Answer::Send(
        200,
        json!({"jsonrpc": "2.0", "id": req.body["id"], "error": {"code": code, "message": message}})
            .to_string(),
    )
}

/// A responder answering each method with a fixed result (`null` for others).
fn by_method(answers: Value) -> Canned {
    serve(move |req, _| result(req, answers.get(req.method()).unwrap_or(&Value::Null)))
}

fn fixed() -> CredentialSource {
    CredentialSource::Fixed(Credentials {
        username: "user".into(),
        password: "pw".into(),
    })
}

fn write_cookie(path: &Path, password: &str) {
    std::fs::write(path, format!("__cookie__:{password}")).expect("cookie");
}

const A: &str = "rlt1pqurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qursd4f7fz";
const MAIN: &str = "lt1pqurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qursfy7nn6";
const H: &str = "abababababababababababababababababababababababababababababababab";

#[test]
fn calls_with_the_cookie() {
    let dir = tempfile::tempdir().expect("tempdir");
    let cookie = dir.path().join(".cookie");
    write_cookie(&cookie, "secret");
    let canned = serve(|req, _| result(req, &json!(5)));
    let client = JsonRpcClient::new(&canned.url, CredentialSource::Cookie(cookie));
    assert_eq!(
        client.call("getblockcount", Value::Null).expect("call"),
        json!(5)
    );
    let seen = canned.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].auth(), Some("Basic X19jb29raWVfXzpzZWNyZXQ="));
    assert_eq!(
        seen[0].headers.get("content-type").map(String::as_str),
        Some("application/json")
    );
    assert_eq!(seen[0].body["jsonrpc"], "2.0");
    assert_eq!(seen[0].body["method"], "getblockcount");
    assert_eq!(seen[0].body["params"], json!([]));
    assert!(seen[0].body["id"].is_u64());
}

#[test]
fn a_restarted_service_is_followed_by_re_reading_the_cookie() {
    let dir = tempfile::tempdir().expect("tempdir");
    let cookie = dir.path().join(".cookie");
    write_cookie(&cookie, "a");
    let current = Arc::new(Mutex::new("Basic X19jb29raWVfXzph".to_owned()));
    let expected = Arc::clone(&current);
    let canned = serve(move |req, _| {
        if req.auth() == Some(expected.lock().expect("lock").as_str()) {
            result(req, &json!("ok"))
        } else {
            Answer::Send(401, String::new())
        }
    });
    let client = JsonRpcClient::new(&canned.url, CredentialSource::Cookie(cookie.clone()));
    assert_eq!(
        client.call("ping", Value::Null).expect("first"),
        json!("ok")
    );
    // The service restarts with a new cookie.
    write_cookie(&cookie, "b");
    *current.lock().expect("lock") = "Basic X19jb29raWVfXzpi".to_owned();
    assert_eq!(
        client.call("ping", Value::Null).expect("after the restart"),
        json!("ok")
    );
    let auths: Vec<_> = canned
        .seen()
        .iter()
        .map(|r| r.auth().map(str::to_owned))
        .collect();
    assert_eq!(
        auths,
        [
            Some("Basic X19jb29raWVfXzph".to_owned()),
            Some("Basic X19jb29raWVfXzph".to_owned()),
            Some("Basic X19jb29raWVfXzpi".to_owned()),
        ],
        "one 401, then the cookie read again"
    );
}

#[test]
fn fixed_wrong_credentials_fail_once_without_retry() {
    let canned = serve(|_, _| Answer::Send(401, "go away".into()));
    let client = JsonRpcClient::new(&canned.url, fixed());
    match client.call("ping", Value::Null) {
        Err(Error::Auth { body, .. }) => assert_eq!(body, "go away"),
        other => panic!("expected Auth, got {other:?}"),
    }
    assert_eq!(canned.seen().len(), 1);
    assert_eq!(canned.seen()[0].auth(), Some("Basic dXNlcjpwdw=="));
}

#[test]
fn a_missing_cookie_is_a_credentials_error_before_any_request() {
    let dir = tempfile::tempdir().expect("tempdir");
    let canned = serve(|req, _| result(req, &json!(1)));
    let client = JsonRpcClient::new(
        &canned.url,
        CredentialSource::Cookie(dir.path().join("none")),
    );
    assert!(matches!(
        client.call("ping", Value::Null),
        Err(Error::Credentials(_))
    ));
    assert!(canned.seen().is_empty());
}

#[test]
fn error_codes_map_to_kinds() {
    let canned = serve(|req, _| {
        let code = req.body["params"][0].as_i64().expect("code");
        failure(req, code, "no")
    });
    let client = JsonRpcClient::new(&canned.url, fixed());
    for (code, kind) in [
        (-6, RpcErrorKind::InsufficientFunds),
        (-13, RpcErrorKind::WalletLocked),
        (-14, RpcErrorKind::WrongPassword),
        (-18, RpcErrorKind::NoWallet),
        (-50, RpcErrorKind::FeeCap),
        (-51, RpcErrorKind::UneconomicOutput),
        (-32_601, RpcErrorKind::Other),
    ] {
        let e = client
            .call("fail", json!([code]))
            .expect_err("an error answer");
        let rpc = e.rpc().expect("an RPC error");
        assert_eq!(
            (rpc.code, rpc.kind(), rpc.method.as_str()),
            (code, kind, "fail")
        );
        assert_eq!(e.to_string(), format!("fail: no ({code})"));
    }
}

#[test]
fn batch_keeps_order_and_per_call_errors() {
    let canned = serve(|req, _| {
        let calls = req.body.as_array().expect("a batch");
        let mut answers: Vec<Value> = calls
            .iter()
            .map(|c| match c["method"].as_str() {
                Some("bad") => json!({"jsonrpc": "2.0", "id": c["id"], "error": {"code": -8, "message": "nope"}}),
                _ => json!({"jsonrpc": "2.0", "id": c["id"], "result": c["method"]}),
            })
            .collect();
        answers.reverse();
        Answer::Send(200, Value::Array(answers).to_string())
    });
    let client = JsonRpcClient::new(&canned.url, fixed());
    let out = client
        .batch(vec![
            ("one".into(), Value::Null),
            ("bad".into(), json!([])),
            ("three".into(), json!({})),
        ])
        .expect("batch");
    assert_eq!(out[0], Ok(json!("one")));
    assert_eq!(out[1].as_ref().map_err(|e| e.code), Err(-8));
    assert_eq!(out[2], Ok(json!("three")));
    assert_eq!(client.batch(Vec::new()).expect("empty"), Vec::new());
    assert_eq!(
        canned.seen().len(),
        1,
        "one request, and none for an empty batch"
    );

    let short = serve(|_, _| Answer::Send(200, "[]".into()));
    let client = JsonRpcClient::new(&short.url, fixed());
    assert!(matches!(
        client.batch(vec![("x".into(), Value::Null)]),
        Err(Error::Response(_))
    ));
}

#[test]
fn http_errors_bad_answers_and_unreachable_services() {
    let canned = serve(|req, _| match req.method() {
        "status" => Answer::Send(500, "x".repeat(600)),
        "notjson" => Answer::Send(200, "<html>".into()),
        "otherid" => Answer::Send(
            200,
            json!({"jsonrpc": "2.0", "id": 999_999, "result": 1}).to_string(),
        ),
        "empty" => Answer::Send(
            200,
            json!({"jsonrpc": "2.0", "id": req.body["id"]}).to_string(),
        ),
        "badfault" => Answer::Send(
            200,
            json!({"jsonrpc": "2.0", "id": req.body["id"], "error": {"code": "x"}}).to_string(),
        ),
        _ => Answer::Silence,
    });
    let client = JsonRpcClient::new(&canned.url, fixed()).with_timeout(Duration::from_millis(300));
    match client.call("status", Value::Null) {
        Err(Error::Http { status, body, .. }) => {
            assert_eq!(status, 500);
            assert_eq!(
                body.len(),
                500,
                "the start of the answer, at most 500 characters"
            );
        }
        other => panic!("expected Http, got {other:?}"),
    }
    for method in ["notjson", "otherid", "empty", "badfault"] {
        assert!(
            matches!(client.call(method, Value::Null), Err(Error::Response(_))),
            "{method}"
        );
    }
    match client.call("silence", Value::Null) {
        Err(Error::Transport { timed_out, .. }) => assert!(timed_out),
        other => panic!("expected a timeout, got {other:?}"),
    }
    let closed = TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("http://{}/", closed.local_addr().expect("addr"));
    drop(closed);
    match JsonRpcClient::new(url.clone(), fixed()).call("ping", Value::Null) {
        Err(Error::Transport {
            timed_out, url: u, ..
        }) => {
            assert!(!timed_out);
            assert_eq!(u, url);
        }
        other => panic!("expected Transport, got {other:?}"),
    }
}

#[test]
fn floats_never_leave_the_client() {
    let canned = serve(|req, _| result(req, &json!(1)));
    let client = JsonRpcClient::new(&canned.url, fixed());
    assert!(matches!(
        client.call("send", json!({"amount": 1.5})),
        Err(Error::Invalid(_))
    ));
    assert!(matches!(
        client.call("send", json!("text")),
        Err(Error::Invalid(_))
    ));
    assert!(canned.seen().is_empty());
}

#[test]
fn node_client_reads_typed_results() {
    let canned = by_method(json!({
        "getblockchaininfo": {"chain": "regtest", "blocks": 5, "headers": 6, "bestblockhash": H, "time": 10, "mediantime": 9, "pruned": false},
        "getblockhash": H,
        "getblockcount": 5,
        "gettxout": {"confirmations": 2, "value": "50.00000000", "value_units": 5_000_000_000_u64, "coinbase": true, "lock": {"type": "p2pqh", "address": A}},
        "getmempoolinfo": {"size": 1, "bytes": 4_000, "total_fee_units": 1_234, "maxmempool": 1, "minrelayfeerate": 1},
        "estimatesmartfee": {"feerate": 3, "unit": "units/vB", "blocks": 6, "source": "mempool"},
        "sendrawtransaction": H,
        "validateaddress": {"isvalid": true, "address": A, "network": "regtest", "lock": {"type": "p2pqh"}},
        "getconnectioncount": 8,
    }));
    let node = NodeClient::new(JsonRpcClient::new(&canned.url, fixed()));
    let info = node.get_blockchain_info().expect("info");
    assert_eq!(
        (
            info.chain,
            info.blocks,
            info.headers,
            info.best_block_hash.as_str(),
            info.pruned,
            info.prune_height
        ),
        (Network::Regtest, 5, 6, H, false, None)
    );
    assert_eq!(node.get_block_hash(3).expect("hash"), H);
    assert_eq!(node.get_block_count().expect("count"), 5);
    let out = node
        .get_tx_out(H, 0, true)
        .expect("txout")
        .expect("unspent");
    assert_eq!(
        (out.value, out.address.as_deref(), out.coinbase),
        (5_000_000_000, Some(A), true)
    );
    assert_eq!(node.get_mempool_info().expect("mempool").total_fee, 1_234);
    let fee = node.estimate_smart_fee(6).expect("fee");
    assert_eq!(
        (fee.fee_rate, fee.blocks, fee.source.as_str()),
        (3, 6, "mempool")
    );
    assert_eq!(node.send_raw_transaction("00FF").expect("sent"), H);
    assert_eq!(
        node.validate_address(A).expect("verdict"),
        NodeAddressCheck::Valid {
            address: A.into(),
            network: Network::Regtest,
            lock_type: "p2pqh".into()
        }
    );
    assert_eq!(node.get_connection_count().expect("peers"), 8);
    let seen = canned.seen();
    let params: HashMap<&str, &Value> = seen
        .iter()
        .map(|r| (r.method(), &r.body["params"]))
        .collect();
    assert_eq!(params["getblockhash"], &json!([3]));
    assert_eq!(params["gettxout"], &json!([H, 0, true]));
    assert_eq!(params["sendrawtransaction"], &json!(["00ff"]));
    assert_eq!(params["estimatesmartfee"], &json!([6]));

    // Checked before anything is sent.
    let before = canned.seen().len();
    assert!(matches!(
        node.send_raw_transaction("0"),
        Err(Error::Invalid(_))
    ));
    assert!(matches!(node.get_block("xyz", 1), Err(Error::Invalid(_))));
    assert!(matches!(node.estimate_smart_fee(0), Err(Error::Invalid(_))));
    assert_eq!(canned.seen().len(), before);
}

#[test]
fn node_client_refuses_malformed_answers() {
    let canned = by_method(json!({
        "getbestblockhash": "nothex",
        "getblockchaininfo": {"chain": "testnet3", "blocks": 5, "headers": 5, "bestblockhash": H, "time": 1, "mediantime": 1},
        "getblockcount": -1,
        "validateaddress": {"isvalid": true, "address": MAIN, "network": "regtest", "lock": {"type": "p2pqh"}},
    }));
    let node = NodeClient::new(JsonRpcClient::new(&canned.url, fixed()));
    assert!(matches!(
        node.get_best_block_hash(),
        Err(Error::Response(_))
    ));
    assert!(matches!(
        node.get_blockchain_info(),
        Err(Error::Response(_))
    ));
    assert!(matches!(node.get_block_count(), Err(Error::Response(_))));
    assert!(
        matches!(node.validate_address(MAIN), Err(Error::Response(_))),
        "the node's verdict must agree with this SDK's parser"
    );
    assert_eq!(node.get_tx_out(H, 0, true).expect("spent"), None);
}

#[test]
fn wallet_client_sends_amounts_as_decimal_strings() {
    // covers: [WAL-8]
    let canned = by_method(json!({
        "send": {"txid": H, "fee": "0.00001357", "fee_units": 1_357, "vsize": 1_357, "fee_rate": 1},
        "sendmany": {"txid": H, "fee": "0.00002000", "fee_units": 2_000, "vsize": 2_000, "fee_rate": 1},
    }));
    let wallet = WalletClient::new(
        JsonRpcClient::new(&canned.url, fixed()),
        Some(Network::Regtest),
    );
    let sent = wallet
        .send(&SendRequest {
            address: A.to_uppercase(),
            amount: AmountInput::Units(150_000_000),
            fee_rate: Some(2),
            options: SpendOptions {
                max_fee: Some("0.01".into()),
                allow_uneconomic: true,
                ..SpendOptions::default()
            },
        })
        .expect("sent");
    assert_eq!(
        (sent.txid.as_str(), sent.fee, sent.vsize),
        (H, 1_357, 1_357)
    );
    let other = encode_address(Network::Regtest, AddressKind::P2pqms, &[7; 32]).expect("address");
    let many = wallet
        .send_many(
            &[(A.into(), "0.5".into()), (other.clone(), 1_u64.into())],
            None,
            &SpendOptions::default(),
        )
        .expect("sendmany");
    assert_eq!(many.fee, 2_000);
    let seen = canned.seen();
    assert_eq!(
        seen[0].body["params"],
        json!({"address": A, "amount": "1.5", "fee_rate": 2, "max_fee": "0.01", "allow_uneconomic": true})
    );
    assert_eq!(
        seen[1].body["params"],
        json!({"outputs": {A: "0.5", other.as_str(): "0.00000001"}})
    );

    // Refused before anything is sent: another network's address, zero, a bad fee rate, an
    // address twice in one sendmany.
    let send = |address: &str, amount: AmountInput, fee_rate| {
        wallet.send(&SendRequest {
            address: address.into(),
            amount,
            fee_rate,
            options: SpendOptions::default(),
        })
    };
    assert!(matches!(
        send(MAIN, 1_u64.into(), None),
        Err(Error::Address(_))
    ));
    assert!(matches!(send(A, 0_u64.into(), None), Err(Error::Amount(_))));
    assert!(matches!(
        send(A, "1.000000001".into(), None),
        Err(Error::Amount(_))
    ));
    assert!(matches!(
        send(A, 1_u64.into(), Some(1_001)),
        Err(Error::Invalid(_))
    ));
    let twice = [(A.into(), 1_u64.into()), (A.to_uppercase(), 2_u64.into())];
    assert!(matches!(
        wallet.send_many(&twice, None, &SpendOptions::default()),
        Err(Error::Invalid(_))
    ));
    assert_eq!(canned.seen().len(), 2);
}

#[test]
fn wallet_client_checks_what_it_reads() {
    let invoice = |uri: &str| {
        json!({"id": 1, "address": A, "uri": uri, "amount": "1.00000000", "amount_units": 100_000_000,
               "label": null, "message": null, "created": 1, "expires": 2, "status": "paid", "late": false,
               "confirmations": 3, "received": "1.00000000", "received_units": 100_000_000,
               "unconfirmed": "0.00000000", "unconfirmed_units": 0, "txids": [H]})
    };
    let canned = by_method(json!({
        "getbalances": {"confirmed": "1.00000000", "confirmed_units": 100_000_000, "unconfirmed": "0.00000000",
                         "unconfirmed_units": 0, "immature": "0.00000000", "immature_units": 0,
                         "total": "1.00000000", "total_units": 100_000_001_u64},
        "getinvoice": invoice(&format!("lataris:{A}?amount=1")),
        "listinvoices": [invoice(&format!("lataris:{A}?amount=2"))],
        "getnewaddress": MAIN,
        "getwalletinfo": {"loaded": false, "network": "regtest", "node_height": 7},
    }));
    let mut wallet = WalletClient::new(JsonRpcClient::new(&canned.url, fixed()), None);
    let info = wallet.get_wallet_info().expect("info");
    assert_eq!(
        (info.network, info.node_height, info.wallet),
        (Network::Regtest, Some(7), None)
    );
    assert_eq!(
        wallet.network(),
        Some(Network::Regtest),
        "the network is learnt from the service"
    );
    assert!(
        matches!(wallet.get_balances(), Err(Error::Response(_))),
        "the two forms of total disagree"
    );
    let paid = wallet.get_invoice(1).expect("invoice");
    assert_eq!(
        (paid.status, paid.amount, paid.status.is_settled()),
        (InvoiceState::Paid, 100_000_000, true)
    );
    assert!(
        matches!(wallet.list_invoices(), Err(Error::Response(_))),
        "a link that asks for another amount is refused"
    );
    assert!(
        matches!(wallet.get_new_address(None), Err(Error::Response(_))),
        "an address for another network is refused"
    );
    assert!(matches!(wallet.get_invoice(0), Err(Error::Invalid(_))));
}

#[test]
fn invoices_are_checked_before_they_are_asked_for() {
    // covers: [WAL-8], [POL-3]
    let canned = serve(|req, _| result(req, &Value::Null));
    let wallet = WalletClient::new(
        JsonRpcClient::new(&canned.url, fixed()),
        Some(Network::Regtest),
    );
    let ask = |amount: AmountInput, label: Option<String>, expires_in| {
        wallet.create_invoice(&InvoiceRequest {
            amount,
            label,
            message: None,
            expires_in,
        })
    };
    assert!(
        matches!(ask(4_999_u64.into(), None, None), Err(Error::Amount(_))),
        "below the dust limit"
    );
    assert!(matches!(
        ask(5_000_u64.into(), Some("a\u{202e}b".into()), None),
        Err(Error::Text(_))
    ));
    assert!(matches!(
        ask(5_000_u64.into(), None, Some(0)),
        Err(Error::Invalid(_))
    ));
    assert!(matches!(
        ask(5_000_u64.into(), None, Some(31_536_001)),
        Err(Error::Invalid(_))
    ));
    assert!(canned.seen().is_empty());
    // An accepted request is sent (the canned answer is not an invoice, so it is refused after).
    assert!(matches!(
        ask(5_000_u64.into(), Some("Rent".into()), Some(60)),
        Err(Error::Response(_))
    ));
    assert_eq!(
        canned.seen()[0].body["params"],
        json!({"amount": "0.00005", "label": "Rent", "expires_in": 60})
    );
}

#[test]
fn savings_addresses_only_with_the_active_versions_option() {
    // covers: [ADDR-1]
    let savings = encode_address(Network::Regtest, AddressKind::P2slh, &[7; 32]).expect("address");
    let canned = by_method(json!({ "getnewaddress": savings }));
    let rpc = || JsonRpcClient::new(&canned.url, fixed());
    let plain = WalletClient::new(rpc(), Some(Network::Regtest));
    assert!(matches!(
        plain.get_new_address(None),
        Err(Error::Response(_))
    ));
    let active = WalletClient::new(rpc(), Some(Network::Regtest))
        .with_active_versions(ActiveVersions::SAVINGS);
    assert_eq!(
        active.get_new_address(Some("savings")).expect("active"),
        savings
    );
    let send = |w: &WalletClient| {
        w.send(&SendRequest {
            address: savings.clone(),
            amount: 1_u64.into(),
            fee_rate: None,
            options: SpendOptions::default(),
        })
    };
    assert!(matches!(send(&plain), Err(Error::Address(e)) if e.reason.as_str() == "inactive"));
    let before = canned.seen().len();
    assert!(
        matches!(send(&active), Err(Error::Response(_))),
        "sent, the canned answer is not a send result"
    );
    assert_eq!(canned.seen().len(), before + 1);
}
