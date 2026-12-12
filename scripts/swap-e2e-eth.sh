#!/usr/bin/env bash
# End-to-end swaps between Lataris and Ethereum (docs/SWAPS.md): anvil with the SwapLock contract and a
# test token standing in for USDC, a real latarisd regtest, the maker kit on loopback, the taker through
# two JSON-RPC operators (one a proxy that can lie).
#
#   scripts/swap-e2e-eth.sh [test-name-filter]
#
# Needs Foundry's pinned release (1.10.1), checked against its published SHA-256 and kept outside the
# repository: LTR_FOUNDRY=<directory with forge and anvil> (default
# ~/Downloads/lataris-plans/tools/foundry-1.10.1). The builds and the tests run through scripts/heavy.sh.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

: "${LTR_FOUNDRY:=$HOME/Downloads/lataris-plans/tools/foundry-1.10.1}"
for tool in forge anvil; do
  if [ ! -x "$LTR_FOUNDRY/$tool" ]; then
    echo "swap-e2e-eth: no $tool in $LTR_FOUNDRY (set LTR_FOUNDRY to a verified Foundry 1.10.1)" >&2
    exit 2
  fi
done
"$LTR_FOUNDRY/anvil" --version | head -1
export LTR_ANVIL="$LTR_FOUNDRY/anvil"
export LTR_LATARISD="$ROOT/target/debug/latarisd"

HEAVY_LABEL=swap-e2e-eth-forge scripts/heavy.sh bash -c "cd contracts/evm && '$LTR_FOUNDRY/forge' build --offline"
HEAVY_LABEL=swap-e2e-eth-build scripts/heavy.sh cargo build --locked -p latarisd
HEAVY_LABEL=swap-e2e-eth scripts/heavy.sh cargo test --locked -p ltr-maker --test evm_swap_e2e -- --ignored --test-threads=1 "$@"
