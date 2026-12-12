#!/usr/bin/env bash
# The browser wallet's core on wasm32 (ADR 0021, Gate 0), and the light client's view of ltr-p2p.
#
#   scripts/wasm_check.sh            build the wasm core; check its dependency tree; build ltr-p2p
#                                    without the node and check that it pulls none of it
#   scripts/wasm_check.sh --timing   also time Argon2id (KdfParams::DEFAULT) in headless Chromium
#
# Needs the wasm32-unknown-unknown target of the pinned toolchain (rustup target add
# wasm32-unknown-unknown). --timing also needs wasm-bindgen-cli at the wasm-bindgen version in
# Cargo.lock, and the web apps' packages installed (pnpm install), for Playwright.
#
# getrandom 0.4 needs no cfg or rustflags on this target: the wasm leaf crate (tests/wasm) turns on
# its `wasm_js` feature, and no library does.
set -euo pipefail
# shellcheck source=scripts/env.sh
. "$(dirname "$0")/env.sh"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
HEAVY="$ROOT/scripts/heavy.sh"
TARGET=wasm32-unknown-unknown

HEAVY_LABEL=ltr-wasm "$HEAVY" cargo build --locked -q -p ltr-wasm-check --target "$TARGET" --release
WASM="target/$TARGET/release/ltr_wasm_check.wasm"
[ -f "$WASM" ] || { echo "wasm_check.sh: $WASM was not built" >&2; exit 1; }
echo "wasm core: $WASM ($(wc -c <"$WASM") bytes)"

# The browser wallet's core as it ships (crates/ltr-wallet-web; scripts/build-wallet-wasm.sh adds the glue).
HEAVY_LABEL=ltr-wallet-web "$HEAVY" cargo build --locked -q -p ltr-wallet-web --target "$TARGET" --release
WEB="target/$TARGET/release/ltr_wallet_web.wasm"
[ -f "$WEB" ] || { echo "wasm_check.sh: $WEB was not built" >&2; exit 1; }
if grep -q ltr_test_net_build "$WEB"; then
  echo "wasm_check.sh: the release core was built with the test-net feature" >&2
  exit 1
fi
echo "browser wallet core: $WEB ($(wc -c <"$WEB") bytes)"

for pkg in ltr-wasm-check ltr-wallet-web; do
  # One getrandom in the wasm tree (0.4, with its browser backend): 0.2 and 0.3 have no backend
  # here, and would fail at run time or pull in another JavaScript shim.
  tree="$(cargo tree --locked -q -p "$pkg" --target "$TARGET" -e normal --prefix none)"
  if grep -Eq '^getrandom v0\.[23]\.' <<<"$tree"; then
    echo "wasm_check.sh: getrandom 0.2 or 0.3 is in the wasm tree of $pkg:" >&2
    grep -E '^getrandom v' <<<"$tree" | sort -u >&2
    exit 1
  fi
  # Nothing native in the wasm tree: no database, no node, no sockets.
  # Nor RandomX or any C++: the browser wallet trusts its wallet service and checks no proof of work (ADR 0022).
  for crate in redb ltr-node ltr-chain ltr-mempool ltr-p2p ltr-rpc ltr-storage ltr-randomx cc tokio ureq; do
    if grep -q "^$crate v" <<<"$tree"; then
      echo "wasm_check.sh: $crate is in the wasm tree of $pkg" >&2
      exit 1
    fi
  done
  echo "wasm tree of $pkg: one getrandom ($(grep -E '^getrandom v' <<<"$tree" | cut -d' ' -f2 | sort -u)), nothing native"
done

# ltr-p2p for a light client (the Android wallet): the protocol without the node's crates.
HEAVY_LABEL=ltr-p2p-light "$HEAVY" cargo build --locked -q -p ltr-p2p --no-default-features
p2p="$(cargo tree --locked -q -p ltr-p2p --no-default-features -e normal --prefix none)"
for crate in ltr-node ltr-chain ltr-mempool ltr-storage; do
  if grep -q "^$crate v" <<<"$p2p"; then
    echo "wasm_check.sh: ltr-p2p without its node feature still pulls $crate" >&2
    exit 1
  fi
done
echo "ltr-p2p without the node: builds, and pulls no node crate"

if [ "${1:-}" = "--timing" ]; then
  version="$(grep -A1 '^name = "wasm-bindgen"$' Cargo.lock | sed -n 's/^version = "\(.*\)"/\1/p')"
  if ! wasm-bindgen --version 2>/dev/null | grep -q " $version\$"; then
    echo "wasm_check.sh: wasm-bindgen-cli $version is needed (cargo install wasm-bindgen-cli --version $version --locked)" >&2
    exit 1
  fi
  OUT="target/wasm-check"
  rm -rf "$OUT"
  wasm-bindgen --target web --no-typescript --out-dir "$OUT/pkg" "$WASM"
  cp tests/wasm/harness/index.html tests/wasm/harness/worker.js "$OUT/"
  HEAVY_LABEL=ltr-wasm-timing "$HEAVY" node tests/wasm/harness/run.mjs "$OUT"
fi
