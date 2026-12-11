#!/usr/bin/env bash
# The browser wallet's core (crates/ltr-wallet-web) for wasm32, with its JavaScript glue, for the web
# wallet's browser build (apps/wallet-web, VITE_WALLET_BACKEND=browser).
#
#   scripts/build-wallet-wasm.sh              release core for the public test network → target/wallet-wasm/pkg
#   scripts/build-wallet-wasm.sh --test-net   the end-to-end tests' core (regtest)     → target/wallet-wasm-test/pkg
#   … --out <dir>                             write the glue and the wasm to <dir> instead
#
# Needs the wasm32-unknown-unknown target and wasm-bindgen-cli at the wasm-bindgen version in Cargo.lock
# (cargo install wasm-bindgen-cli --version 0.2.130 --locked). No wasm-opt (ADR 0021).
#
# A release core must not have the `test-net` feature: that build alone exports `ltr_test_net_build`, and
# this script refuses a release whose wasm names it.
set -euo pipefail
# shellcheck source=scripts/env.sh
. "$(dirname "$0")/env.sh"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
TARGET=wasm32-unknown-unknown

test_net=0
out=""
while [ $# -gt 0 ]; do
  case "$1" in
    --test-net) test_net=1 ;;
    --out) out="$2"; shift ;;
    *) echo "build-wallet-wasm.sh: unknown argument $1" >&2; exit 2 ;;
  esac
  shift
done

version="$(grep -A1 '^name = "wasm-bindgen"$' Cargo.lock | sed -n 's/^version = "\(.*\)"/\1/p')"
if ! wasm-bindgen --version 2>/dev/null | grep -q " $version\$"; then
  echo "build-wallet-wasm.sh: wasm-bindgen-cli $version is needed (cargo install wasm-bindgen-cli --version $version --locked)" >&2
  exit 1
fi

features=()
if [ "$test_net" = 1 ]; then
  features=(--features test-net)
  # A separate target directory: the release and the test build never overwrite each other's core.
  export CARGO_TARGET_DIR="$ROOT/target/wasm-test-net"
  out="${out:-$ROOT/target/wallet-wasm-test/pkg}"
else
  out="${out:-$ROOT/target/wallet-wasm/pkg}"
fi
target_dir="${CARGO_TARGET_DIR:-$ROOT/target}"

HEAVY_LABEL=ltr-wallet-wasm "$ROOT/scripts/heavy.sh" cargo build --locked -q -p ltr-wallet-web --target "$TARGET" --release ${features[@]+"${features[@]}"}
wasm="$target_dir/$TARGET/release/ltr_wallet_web.wasm"
[ -f "$wasm" ] || { echo "build-wallet-wasm.sh: $wasm was not built" >&2; exit 1; }

if [ "$test_net" = 0 ] && grep -q ltr_test_net_build "$wasm"; then
  echo "build-wallet-wasm.sh: the release core was built with the test-net feature" >&2
  exit 1
fi

rm -rf "$out"
mkdir -p "$out"
wasm-bindgen --target web --no-typescript --out-dir "$out" "$wasm"
echo "wallet core: $out ($(wc -c <"$out/ltr_wallet_web_bg.wasm") bytes, network $([ "$test_net" = 1 ] && echo regtest || echo devnet))"
