# lataris-sdk (Rust)

A Rust library for integrating with Lataris: Bech32m addresses ([ADDR-1]), `lataris:` payment links and
exact amounts ([WAL-8]), and a blocking JSON-RPC client for the node (`latarisd`, `docs/RPC.md`) and the
wallet service (`ltr-walletd`, `docs/WALLET.md`) with cookie authentication. It is the Rust twin of the
TypeScript SDK (`packages/sdk`) and the Python SDK (`packages/sdk-python`): the same checks in the same
order, the same error reasons, tested against the same vector files.

Lataris is pre-launch and unaudited, and so is this SDK. Do not secure real value with it. The crate is
not published (`publish = false`); use it as a path dependency.

## Use

```toml
[dependencies]
lataris-sdk = { path = "/path/to/lataris/packages/sdk-rust" }
```

```rust
use lataris_sdk::{
    AmountInput, Network, NodeClient, SendRequest, SpendOptions, WalletClient, format_ltr,
    parse_address, parse_ltr, parse_payment_uri,
};

let request = parse_payment_uri("lataris:rlt1…?amount=1.5&label=Table%204", Network::Regtest)?;
request.amount;                                   // Some(150_000_000): u64 units, never a float
parse_ltr("0.25")?;                               // 25_000_000
format_ltr(150_000_000);                          // "1.5"

let node = NodeClient::local(Network::Regtest, None, None)?;   // ~/.lataris/regtest/.cookie (Windows: %LOCALAPPDATA%\Lataris\regtest\.cookie)
node.get_blockchain_info()?.blocks;
let wallet = WalletClient::local(Network::Regtest, None, None, None)?;  // …/regtest/wallet/.cookie
wallet.send(&SendRequest {
    address: "rlt1…".into(),
    amount: AmountInput::from("0.25"),
    fee_rate: Some(2),
    options: SpendOptions::default(),
})?;
```

## What it gives you

- **Addresses** (`src/address.rs`). `parse_address(text, network)` returns `ltr_primitives::Address`
  (re-exported, with `AddressKind`, `ActiveVersions` and `Network`): the node's own parser has the last
  word, so the address versions it knows arrive with it. Before that the text is checked in the order of
  the other SDKs, so a refusal names the same `reason`: encoding, case, variant, checksum, version,
  inactive, padding, length, prefix, network. `encode_address`, `is_valid_address`.
- **Savings addresses** (versions 3 and 4, ADR 0020). Refused by default with reason `inactive`. A caller
  that knows savings outputs are active where it works passes them: `parse_address_with(text, network,
  active_versions(&[3, 4])?)`, `parse_payment_uri_with`, `NodeClient::with_active_versions`,
  `WalletClient::with_active_versions` (the `activeVersions` / `active_versions` option of the other
  SDKs). The SDK never decides that by itself.
- **Exact amounts** (`src/amount.rs`). `u64` units (10^8 per LTR) or decimal strings of LTR, with the
  services' own syntax: `parse_ltr`, `format_ltr`, `format_ltr_fixed`, `to_units`, `to_positive_units`,
  `read_amount` (both forms of a result's amount, which must agree). `MAX_MONEY`, `DUST_LIMIT`.
- **Payment links** (`src/uri.rs`). `parse_payment_uri` and `format_payment_uri` follow
  `crates/ltr-wallet/src/payreq.rs` step by step; `check_text` for labels and messages.
- **JSON-RPC** (`src/rpc.rs`). `JsonRpcClient`: Basic auth from fixed credentials, a cookie file (read
  for the first call and again once after a 401, so a restarted service is followed) or your own
  function; a 30 s default timeout (`with_timeout`, `call_with_timeout`); batches with per-call errors.
  A floating-point number in the parameters is refused: amounts travel as decimal strings. Plain HTTP
  only (no TLS), and proxy settings in the environment are ignored, so the cookie never leaves for a
  proxy: keep the client on the service's machine or behind your own authenticated tunnel.
- **Typed clients** (`src/node.rs`, `src/wallet.rs`). `NodeClient`: `get_blockchain_info`,
  `get_block_count`, `get_best_block_hash`, `get_block_hash`, `get_block_header`, `get_block`,
  `get_raw_transaction`, `send_raw_transaction`, `get_tx_out`, `get_mempool_info`,
  `estimate_smart_fee`, `validate_address` (the node's verdict must agree with this parser),
  `get_connection_count`, `get_health`. `WalletClient`: `get_wallet_info`, `get_balances`,
  `get_new_address`, `get_receive_address`, `validate_address`, `send`, `send_many`, `estimate_fees`,
  `list_transactions`, `create_invoice`, `get_invoice`, `list_invoices`. Inputs are checked before
  anything is sent; answers are checked field by field (`Error::Response` otherwise), invoices
  included: an invoice's link must ask for exactly its address and amount. Any other method:
  `call(method, params)`.
- **Errors** (`src/error.rs`). One `Error` enum: `Amount`, `Address`, `Text`, `PaymentUri` (each with a
  `reason` whose `as_str()` is the other SDKs' word), `Invalid`, `Credentials`, `Transport`
  (`timed_out`), `Auth` (401), `Http`, `Response`, `Rpc` (`code`, `message`, `method`; `kind()` names
  -6, -13, -14, -18, -50 and -51).

## Tests

```sh
scripts/heavy.sh cargo test -p lataris-sdk
```

`tests/vectors.rs` reads `packages/sdk/vectors/wal8.json` and `testdata/consensus/rules.json` in place.
`tests/rpc.rs` runs the clients against a canned HTTP responder in the test process; no node or wallet
service is started.

Not covered: the chain-work helpers of the Python SDK (`work_on_top`, `seconds_of_work_on_top`), the
TypeScript SDK's wording helpers (`invoiceStatusText`, `confirmationMeter`) and its browser session
(`WalletSession`), and wrappers for PSLT, multisig, savings and mining methods (use `call`).
