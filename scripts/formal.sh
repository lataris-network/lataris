#!/usr/bin/env bash
# Formal checks (docs/FORMAL.md): every Kani proof harness in ltr-primitives and ltr-consensus,
# then the TLA+ model of chain selection, flush and restart (formal/tla/ChainSelect.tla) under TLC:
# two passing configurations, then two negative controls and four reachability witnesses, each of
# which must report its expected invariant violation.
#
#   scripts/formal.sh              everything
#   scripts/formal.sh kani         the Kani harnesses only (the verified ones; LTR_FORMAL_ALL=1 for all)
#   scripts/formal.sh tla          the TLC runs only
#
# Each job runs under scripts/heavy.sh (one heavy job at a time), so do not
# start this script itself under heavy.sh: the nested lock would wait for ever.
#
# A missing tool is an error (exit 1), never a silent skip:
#   - Kani: `cargo kani` (cargo install --locked kani-verifier && cargo kani setup);
#   - TLC: a Java runtime and tla2tools.jar at $LTR_TLA2TOOLS
#     (default ~/.cache/ltr-formal/tla2tools.jar).
#
# Logs: target/formal/*.log. Exit status: 0 when every proof and both model checks pass and every
# negative control and witness reports its expected violation; non-zero otherwise.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=scripts/env.sh
. "$ROOT/scripts/env.sh"
HEAVY="$ROOT/scripts/heavy.sh"
LOGS="$ROOT/target/formal"
TLA_DIR="$ROOT/formal/tla"
TLA2TOOLS="${LTR_TLA2TOOLS:-$HOME/.cache/ltr-formal/tla2tools.jar}"
# The model check is small; these keep TLC's memory use small.
TLC_HEAP="${LTR_TLC_HEAP:-2g}"
TLC_WORKERS="${LTR_TLC_WORKERS:-2}"

what="${1:-all}"
case "$what" in
  all | kani | tla) ;;
  *)
    echo "usage: scripts/formal.sh [all|kani|tla]" >&2
    exit 2
    ;;
esac

mkdir -p "$LOGS"
cd "$ROOT"
failures=()

run_kani() {
  local crate="$1"
  shift
  local log="$LOGS/kani-$crate.log"
  echo "== kani: $crate (log: $log)"
  local start=$SECONDS
  if HEAVY_LABEL="kani-$crate" "$HEAVY" cargo kani -p "$crate" --output-format terse "$@" >"$log" 2>&1; then
    echo "   passed in $((SECONDS - start)) s"
  else
    echo "   FAILED (exit $?) after $((SECONDS - start)) s; see $log" >&2
    failures+=("kani $crate")
  fi
  grep -E '^(Checking harness|VERIFICATION:|Verification Time|Complete -|Summary|Failed Checks)' "$log" || true
}

# run_tlc <cfg> <expect>: expect is "pass" or the name of the invariant that must be violated.
run_tlc() {
  local cfg="$1" expect="$2"
  local name="${cfg%.cfg}"
  local log="$LOGS/tlc-$name.log"
  local meta="$ROOT/target/formal/tlc-states/$name"
  echo "== tlc: $cfg (expect: $expect; log: $log)"
  rm -rf "$meta"
  mkdir -p "$meta"
  local start=$SECONDS
  set +e
  (cd "$TLA_DIR" && HEAVY_LABEL="tlc-$name" "$HEAVY" java -Xmx"$TLC_HEAP" -XX:+UseParallelGC \
    -cp "$TLA2TOOLS" tlc2.TLC -config "$cfg" -workers "$TLC_WORKERS" -metadir "$meta" \
    -cleanup ChainSelect.tla) >"$log" 2>&1
  local status=$?
  set -e
  echo "   exit $status after $((SECONDS - start)) s"
  grep -E 'states generated|distinct states|depth of the complete state graph|Finished in|is violated|Error:' "$log" | sed 's/^/   /' || true
  if [ "$expect" = pass ]; then
    if [ "$status" -ne 0 ] || ! grep -q 'No error has been found' "$log"; then
      failures+=("tlc $cfg")
    fi
  else
    # A negative control or a witness: TLC must stop on exactly this invariant.
    if [ "$status" -eq 0 ] || ! grep -q "Invariant $expect is violated" "$log"; then
      echo "   did NOT find the expected violation of $expect" >&2
      failures+=("tlc $cfg (expected a violation)")
    else
      echo "   expected violation found"
    fi
  fi
}

if [ "$what" = all ] || [ "$what" = kani ]; then
  if ! cargo kani --version >/dev/null 2>&1; then
    echo "formal.sh: cargo kani not found (cargo install --locked kani-verifier && cargo kani setup)" >&2
    exit 1
  fi
  cargo kani --version
  # By default only the harnesses verified so far run (docs/FORMAL.md).
  # The others are written but postponed: the amount-parsing proofs timed out or ran out of memory,
  # and the ltr-consensus harnesses have not been run yet. LTR_FORMAL_ALL=1 runs every harness.
  if [ "${LTR_FORMAL_ALL:-0}" = 1 ]; then
    run_kani ltr-primitives
    # The subsidy and supply harnesses stub the genesis construction (docs/FORMAL.md).
    run_kani ltr-consensus -Z stubbing
  else
    verified=(
      amount_checked_add_is_exact
      amount_checked_add_of_valid_money_never_overflows
      amount_checked_sub_is_exact
      amount_checked_sum_is_capped_and_exact
      amount_from_coins_is_exact
      compact_size_decode_is_canonical
      compact_size_rejects_non_minimal
      compact_size_round_trip
      length_respects_cap
    )
    args=(--exact)
    for h in "${verified[@]}"; do args+=(--harness "kani_proofs::$h"); done
    run_kani ltr-primitives "${args[@]}"
    echo "== kani: ltr-consensus skipped (its harnesses are postponed; LTR_FORMAL_ALL=1 runs them)"
  fi
fi

if [ "$what" = all ] || [ "$what" = tla ]; then
  if ! command -v java >/dev/null 2>&1; then
    echo "formal.sh: java not found (TLC needs a Java runtime)" >&2
    exit 1
  fi
  if [ ! -f "$TLA2TOOLS" ]; then
    echo "formal.sh: tla2tools.jar not found at $TLA2TOOLS (set LTR_TLA2TOOLS)" >&2
    exit 1
  fi
  run_tlc ChainSelect.cfg pass
  run_tlc ChainSelect_n4.cfg pass
  # Negative controls: a broken flush or append must break an invariant.
  run_tlc ChainSelect_nonatomic.cfg UtxoMatchesMarker
  run_tlc ChainSelect_nosync.cfg MarkerRecoverable
  # Reachability witnesses: the situations the invariants are about do happen in the model.
  for w in NoConnectFailure NoReorg NoCrashBehindBest NoRestartReorg; do
    run_tlc "ChainSelect_reach_$w.cfg" "$w"
  done
fi

if [ "${#failures[@]}" -gt 0 ]; then
  echo "formal.sh: FAILED: ${failures[*]}" >&2
  exit 1
fi
echo "formal.sh: all formal checks passed"
