#!/usr/bin/env bash
# End-to-end swap tests on local chains (docs/SWAPS.md): a real bitcoind -regtest and a real latarisd
# regtest, the maker kit on loopback, the taker through two Esplora shims: as a bare engine
# (swap_e2e) and as the wallet service the apps run (walletd_swap_e2e: ltr-walletd over its API). And what a round
# of the kit takes with a full mempool (mempool_e2e).
#
#   scripts/swap-e2e.sh [test-name-filter]
#
# Needs the official Bitcoin Core release, checked against its SHA256SUMS and the builder signatures and
# kept outside the repository: LTR_BITCOIND=<path to bitcoind> (default
# ~/Downloads/lataris-plans/tools/bitcoind). Both builds and the tests run through scripts/heavy.sh.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

: "${LTR_BITCOIND:=$HOME/Downloads/lataris-plans/tools/bitcoind}"
if [ ! -x "$LTR_BITCOIND" ]; then
  echo "swap-e2e: no bitcoind at $LTR_BITCOIND (set LTR_BITCOIND to a verified Bitcoin Core release)" >&2
  exit 2
fi
"$LTR_BITCOIND" --version | head -1
export LTR_BITCOIND
export LTR_LATARISD="$ROOT/target/debug/latarisd"
export LTR_WALLETD="$ROOT/target/debug/ltr-walletd"

HEAVY_LABEL=swap-e2e-build scripts/heavy.sh cargo build --locked -p latarisd -p ltr-walletd
HEAVY_LABEL=swap-e2e scripts/heavy.sh cargo test --locked -p ltr-maker --test swap_e2e --test walletd_swap_e2e --test mempool_e2e -- --ignored --test-threads=1 "$@"
