#!/usr/bin/env bash
# Coverage (docs/TESTING.md): line and region coverage of the workspace's tests, per crate, with a floor for
# the code that decides consensus (scripts/coverage_floor.py). The HTML report is in target/coverage/html.
#
# Usage: scripts/coverage.sh        (needs cargo-llvm-cov and the llvm-tools component)
set -euo pipefail
cd "$(dirname "$0")/.."
# shellcheck source=scripts/env.sh
. scripts/env.sh
out=target/coverage
mkdir -p "$out"
HEAVY_LABEL=coverage scripts/heavy.sh cargo llvm-cov --workspace --locked --no-report
HEAVY_LABEL=coverage-report scripts/heavy.sh bash -c "cargo llvm-cov report --json --summary-only --output-path $out/summary.json && cargo llvm-cov report --html --output-dir $out"
python3 -I scripts/coverage_floor.py "$out/summary.json"
