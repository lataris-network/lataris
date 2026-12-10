#!/usr/bin/env bash
# The differential walk (docs/TESTING.md): seeded random chains through the Rust chainstate, with every
# block's verdict and the tip after it checked again by the independent Python reference
# (scripts/vectors/rules_check.py, written from SPEC alone). See crates/ltr-chain/examples/diff_vectors.rs.
#
# Usage: scripts/diff.sh [FIRST_SEED [LAST_SEED [STEPS]]]
#   scripts/diff.sh              seeds 1 to 3, 300 steps each (what check.sh runs)
#   scripts/diff.sh 1 200 2000   seeds 1 to 200, 2,000 steps each
# Results: target/diff/walk<seed>.json, and check<seed>.log for the Python side. Exit 1 on any
# disagreement, or when the walk itself fails.
set -euo pipefail
cd "$(dirname "$0")/.."
# shellcheck source=scripts/env.sh
. scripts/env.sh
first="${1:-1}" last="${2:-3}" steps="${3:-300}"
HEAVY_LABEL=ltr-diff scripts/heavy.sh cargo build --locked -q -p ltr-chain --example diff_vectors
out=target/diff
mkdir -p "$out"
fail=0
for s in $(seq "$first" "$last"); do
  if ! target/debug/examples/diff_vectors "$s" "$steps" >"$out/walk$s.json" 2>"$out/walk$s.log"; then
    echo "seed $s: the walk failed"; cat "$out/walk$s.log"; fail=1; continue
  fi
  if python3 -I scripts/vectors/rules_check.py "$out/walk$s.json" >"$out/check$s.log" 2>&1; then
    echo "seed $s: $(head -1 "$out/check$s.log")"
  else
    echo "seed $s: DISAGREES"; grep DISAGREES "$out/check$s.log"; fail=1
  fi
done
exit "$fail"
