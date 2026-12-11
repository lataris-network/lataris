# ADR 0021: The wallet core in a browser (wasm32), and the seams it needs
Status: **accepted** (2026-12-11). Gate 0 passed on desktop Chromium; the gate on real phones is still
to be run (below).

**Context.** The web wallet (`wallet.lataris.com`, testnet only) runs the wallet core as WebAssembly in a
dedicated Web Worker, so the recovery words and keys stay out of the page and off every server. Until
now `ltr-wallet` needed a file system (`redb`, `std::fs`, owner-only permissions) and `std::time`, which
panics on `wasm32-unknown-unknown`; walletd's method bodies were tied to its service and to a node
reached over JSON-RPC; and `ltr-p2p` could not be built without the node. The Android light client
(wave 2) needs the same seams.

**Decision.**
- **Randomness.** getrandom 0.4 needs only its `wasm_js` feature on `wasm32-unknown-unknown`: no
  `getrandom_backend` cfg and no rustflags (the 0.4 backend is selected by the feature alone). Only the
  wasm leaf crate turns it on (`tests/wasm`, later `ltr-wallet-web`); no library does. `ltr-crypto`'s
  `sys_rng` feature (`getrandom::SysRng`, ML-DSA's randomized signing) uses the same backend, so it
  resolves to the browser's `crypto.getRandomValues` with no change. The wasm tree has one getrandom
  (0.4.4); 0.2 and 0.3 are not in it, and `scripts/wasm_check.sh` fails if they ever come back.
- **Time.** `ltr_wallet::clock` re-exports `std::time::{Instant, SystemTime}` natively and
  `web_time`'s (the page's `Date.now()` and `performance.now()`) on `wasm32-unknown-unknown`;
  `web-time` is a target-gated dependency.
- **Features.** `ltr-wallet` has `default = ["native"]`; `native` brings `redb`, `ltr-windows`,
  `perms`, `write_private` and the directory constructors (`Wallet::{create, create_restored,
  create_watch_only, create_multisig, open, exists}`). Without it the crate builds for the browser.
- **Storage.** `Store` is `Redb` (native) or `Vault`: the browser vault ([WAL-14]), every record a
  [WAL-13] sealed row held in memory and queued for the host (`Wallet::take_vault_changes`), written in
  one IndexedDB transaction before the worker answers. The rows' key is `Secrets::db_key`, inside the
  [WAL-3] file, so one Argon2id run per unlock opens the file and the rows; a password change rewrites
  only the file. Each commit is an epoch: rows carry their write epoch, which their associated data
  binds with the vault id and row id, and a sealed epoch row holds the epoch and `acc`, the sum mod
  2^256 of SHA-256(row id ‖ write epoch). A vault whose rows do not add up (an older row, a deleted row,
  an injected row, another epoch row) is refused. A whole-profile copy from one moment is consistent
  and not detectable locally (docs/WALLET.md).
- **Address sync** (`ltr_wallet::addrsync`, sans-IO): the vault follows the chain through the wallet
  service by address, in shuffled batches of 100 to 200 keys, with anchors for reorganisations.
- **Shared method bodies.** `ltr-json` holds what JSON-RPC needs without I/O (`RpcError` and the codes,
  `ClientError`, positional-or-named `Params`, the JSON views of transactions, locks and amounts);
  `ltr-rpc` re-exports them at their old paths. `ltr-wallet-api` holds walletd's method bodies and its
  password guard, written against two traits: `Host` (who holds the wallet, counts wrong passwords,
  records unlocks) and `NodeApi` (the node: latarisd over JSON-RPC in walletd, a light client on
  Android, the wallet service in a browser). walletd's `Service` implements `Host`, its `NodeClient`
  implements `NodeApi`, and walletd keeps only its own methods (`stop`, the webhooks) and the browser
  sessions' rules. Without its `native` feature `ltr-wallet-api` builds for wasm32, and the methods
  that make a wallet in a directory are not there.
- **`ltr-p2p` without the node.** A `node` feature (default on) gates the P2P service and the modules
  only it uses (`handler`, `io`, `peer`, `evict`, `orphans`, `presync`); without it the crate is the
  protocol alone (wire format, transport, identity, address manager, seeds, SOCKS5) and pulls no
  `ltr-node`, `ltr-chain` or `ltr-mempool`, for the Android light client.
- **Nothing native in the wasm tree:** no `redb`, `tokio`, `ureq`, `ltr-node`, `ltr-chain`,
  `ltr-mempool`, `ltr-p2p`, `ltr-rpc` (checked by `scripts/wasm_check.sh`).
- No `wasm-opt`; `wasm-bindgen-cli` is pinned to the `wasm-bindgen` version in `Cargo.lock` (0.2.130).

**Gate 0 (2026-12-11).**
1. `ltr-crypto`, `ltr-primitives`, `ltr-consensus` and `ltr-wallet --no-default-features` build for
   `wasm32-unknown-unknown` (release), with ml-dsa 0.1.2, slh-dsa 0.2.0 (default features), ml-kem
   0.3.4, argon2 0.6.0 and chacha20poly1305 0.11.0: `scripts/wasm_check.sh`.
2. `cargo tree -d --target wasm32-unknown-unknown -p ltr-wasm-check -e normal`: the only duplicate is
   `syn` 2 and 3 (proc macros, compile time only). One getrandom (0.4.4) with `wasm_js`; `web-time`
   1.1.0, `wasm-bindgen` 0.2.130, `js-sys` 0.3.107.
3. In headless Chromium 159.0.8154.6 (Playwright 1.65.2) on an AMD Ryzen 5 5600H, in a module Web
   Worker, `KdfParams::DEFAULT` (Argon2id 64 MiB, t = 3, p = 1), one Argon2id run plus the decrypt per
   unlock: **p50 268 ms** (266 to 280 ms, 7 runs, sealing 316 ms) with the machine swapping under other
   builds, and **p50 146 ms** (145 to 157 ms, 5 runs, sealing 152 ms) on a second run; the wasm memory
   grew as one block to **65.4 MiB** both times; a wrong password was refused; the 63 shared wallet
   methods load in the worker. ML-DSA-65 (randomized) and SLH-DSA-SHA2-128s
   sign and verify a 64 KiB message and ML-KEM-768 agrees on a secret, all with the browser's
   randomness (1,484 ms together, SLH-DSA signing most of it). Run with
   `scripts/wasm_check.sh --timing`.
4. **Still to run (a later gate, before the browser wallet opens):** the same worker on a real iPhone, a
   mid-range and a low-end Android phone. Gate: p50 at or below 3 s on the mid-range phone and no
   allocation failure on the iPhone. If time misses, t drops to 2 (at or above `KdfParams::FLOOR`);
   if memory fails, the browser refuses and points to the desktop or Android app. Memory never goes
   below 64 MiB.

**Consequences.** S3 builds `ltr-wallet-web` (wasm-bindgen glue, no I/O) on `Wallet::{create_vault,
open_vault, take_vault_changes, addr_sync_*}`; the release wasm must not have the `test-net` feature
(S3). A testnet reset is detected by the genesis check, not by the vault.
