# lataris_sdk (Python)

A Python 3 library for integrating with Lataris: Bech32m addresses ([ADDR-1]), `lataris:` payment links
and exact amounts ([WAL-8]), and a JSON-RPC client for the node (`latarisd`, `docs/RPC.md`) and the wallet
service (`ltr-walletd`, `docs/WALLET.md`) with cookie authentication. It uses the standard library only:
no third-party package is imported, at run time or in the tests.

Lataris is pre-launch and unaudited, and so is this SDK. Do not secure real value with it. It is the
Python twin of the TypeScript SDK (`packages/sdk`): the same checks in the same order, against the same
vector file.

## Use

There is no package on an index. Install it from a checkout of the repository into a virtual environment
(`python3 -m venv .venv && .venv/bin/pip install ./packages/sdk-python`, Python 3.10 or newer), put
`packages/sdk-python` on the path, or copy the `lataris_sdk` directory into your project:

```python
import sys
sys.path.insert(0, "/path/to/lataris/packages/sdk-python")

from lataris_sdk import (
    parse_address, parse_payment_uri, format_payment_uri, PaymentRequest,
    parse_ltr, format_ltr, node_client, wallet_client, NodeClient, WalletClient,
)

parse_address("rlt1…", "regtest")            # ParsedAddress(address, network, kind, program)
req = parse_payment_uri("lataris:rlt1…?amount=1.5&label=Table%204", "regtest")
req.amount                                    # 150000000 (int units, never a float)
format_payment_uri(req)                       # the canonical link, as the wallet service writes it

node = NodeClient(node_client("regtest"))     # reads ~/.lataris/regtest/.cookie
node.get_blockchain_info()["blocks"]
wallet = WalletClient(wallet_client("regtest"), "regtest")   # ~/.lataris/regtest/wallet/.cookie
wallet.send_many([("rlt1…", 150_000_000), ("rlt1…", "0.25")], fee_rate=2)
```

## What it gives you

- **Exact amounts** (`amount.py`). `int` units (10^8 per LTR) or decimal strings of LTR, with the services'
  own syntax (`parse_ltr`, `format_ltr`, `format_ltr_fixed`, `to_units`). A `float`, a `Decimal` or a `bool`
  is refused. `read_amount(result, "fee")` reads a result's two forms (`"fee"` and `"fee_units"`) and
  refuses the answer when they disagree.
- **Addresses** (`address.py`): `parse_address`, `is_valid_address`, `encode_address`. Full checks:
  checksum and its variant (plain Bech32 is refused), case, prefix (`lt`, `tlt`, `rlt`), version (1 and 2
  only), 32-byte program, zero padding, network.
- **Payment links** (`uri.py`): `parse_payment_uri`, `format_payment_uri`, `check_text`, `is_payment_uri`.
  The rules of [WAL-8]: one each of `amount`, `label` and `message`; `req-` parameters refused; RFC 3986
  percent-encoding (`+` is a plus sign); 256 characters of text without control or text-direction
  characters; 4,096 bytes per link.
- **JSON-RPC** (`rpc.py`): `JsonRpcClient` (JSON-RPC 2.0 over HTTP, Basic auth, batches, timeouts),
  `node_client` and `wallet_client` (default ports and cookie paths per network), `cookie_auth` (re-reads
  the cookie once after a 401, so a restarted service is followed). Numbers with a fraction in answers are
  read as `Decimal`. A `float` in the parameters is refused before anything is sent.
- **Typed helpers** (`clients.py`): `NodeClient` (chain, blocks, transactions, fees, `gethealth`) and
  `WalletClient` (balances, addresses, `send`, `sendmany`, invoices, fees, history), which send amounts as
  decimal strings. `NodeClient.work_on_top(block_hash)` is the chain work on top of a payment's block
  (`chainwork(tip) − chainwork(parent)`; 0 when the block is not, or stops being, in the active chain),
  and `seconds_of_work_on_top` the same in seconds of the network's recent work rate, timed by median time
  past: with a confirmation count, the measures `docs/EXCHANGES.md` recommends (ADR 0014). The seconds are
  relative to the network's own pace and do not show a weaker network; compare `work_on_top` with an
  absolute floor too.
- **Typed errors** (`errors.py`): every error is an `LtrError`. `AmountError`, `AddressError`, `TextError`
  and `PaymentUriError` carry a `reason` (the same strings as the TypeScript SDK); `RpcError` carries the
  service's `code`, with subclasses for -6, -13, -14, -18, -50 and -51.

Two things to know about the wallet API:
- A bare integer amount in a wallet parameter means whole LTR, not units. `WalletClient` always sends
  decimal strings; with `JsonRpcClient.call` directly, convert units with `format_ltr`.
- `sendmany` takes an object keyed by address, so one address can be paid once per transaction.
  `WalletClient.send_many` refuses a list that names an address twice rather than lose a payment.

## Credentials stay on the server

The cookie files (mode 0600) unlock the whole API, and the wallet's can spend. The services listen on
127.0.0.1 and speak plain HTTP. Run the client on the same machine, as a user that may read the cookie;
never put a cookie or `--rpcpassword` in a web page, a log or a URL.

## Tests

```sh
cd packages/sdk-python && python3 -I -m unittest discover -s tests -t .
```

They read the vector files in place, never copies:
- `packages/sdk/vectors/wal8.json`: addresses (valid and invalid, with the reason), payment links (valid
  with their canonical form, invalid with the reason), text and amount formatting. The TypeScript SDK's
  tests use the same file.
- `testdata/consensus/rules.json`: the 18 address vectors of the consensus test set.
- `testdata/consensus/consensus.json`: compact targets, for the chain-work arithmetic.

The RPC tests run a stand-in HTTP server on 127.0.0.1 (Basic auth, JSON-RPC errors and batches, a 401
after a cookie change, a 503, a closed port). They do not start `latarisd` or `ltr-walletd`; the method
names and parameters come from `docs/RPC.md`, `docs/WALLET.md` and the services' source.

Not done: a test against a running regtest node and wallet service, PSLT decoding, animated-QR frames
([WAL-10]), message verification ([WAL-11], which needs ML-DSA-65), and publication to a package index.
