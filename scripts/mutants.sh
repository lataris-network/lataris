#!/usr/bin/env bash
# Mutation testing (docs/TESTING.md): cargo-mutants changes the code of one crate at a time (a `+` to a `-`,
# a function body to a default value, a condition to `true`, …) and runs that crate's tests. A
# mutant the tests do not catch ("missed") is code whose behaviour no test pins down: each one is
# either killed with a new test or explained as a change of no behaviour.
#
# Usage: scripts/mutants.sh [CRATE...]   (default: ltr-primitives ltr-consensus ltr-chain)
# Results: target/mutants/<crate>/mutants.out/{caught,missed,timeout,unviable}.txt
# Slow: every mutant is a rebuild and a test run. One crate takes hours.
set -euo pipefail
cd "$(dirname "$0")/.."
# shellcheck source=scripts/env.sh
. scripts/env.sh
crates=("$@")
[ ${#crates[@]} -gt 0 ] || crates=(ltr-primitives ltr-consensus ltr-chain)
for c in "${crates[@]}"; do
  out="target/mutants/$c"
  mkdir -p "$out"
  echo "==> $c"
  # cargo-mutants exits 2 when mutants were missed and 3 on timeouts: that is the report, not a
  # failed run. 4 means the unmutated tests failed.
  rc=0
  HEAVY_LABEL="mutants-$c" scripts/heavy.sh cargo mutants --package "$c" --test-package "$c" \
    --output "$out" --timeout-multiplier 3 --jobs 1 --cargo-test-arg=--locked || rc=$?
  case "$rc" in 0 | 2 | 3) ;; *) echo "mutants.sh: cargo mutants failed ($rc)" >&2; exit "$rc" ;; esac
  for k in caught missed timeout unviable; do
    printf '%-9s %6s\n' "$k" "$(wc -l < "$out/mutants.out/$k.txt" 2>/dev/null || echo 0)"
  done
done
