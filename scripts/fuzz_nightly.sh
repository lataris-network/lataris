#!/usr/bin/env bash
# Nightly fuzzing campaign: long runs per target under AddressSanitizer, corpora kept between nights,
# every crash kept (docs/FUZZING.md, "Nightly campaign").
#
#   scripts/fuzz_nightly.sh [--hours H] [--seconds S] [--out DIR] [--max-crashes N] [TARGET...]
#
#   --hours H        fuzzing time per target, in hours (default: $LTR_FUZZ_HOURS or 1; decimals allowed)
#   --seconds S      the same in seconds (wins over --hours; for short smoke runs)
#   --out DIR        where this night's crashes and logs go (default: fuzz/artifacts/nightly-<UTC date>)
#   --max-crashes N  stop restarting a target after N crashes in one night (default 20)
#   TARGET...        default: every target of `cargo fuzz list`
#
# Each target runs with `--sanitizer address` and -O for its whole time budget. Its corpus is
# fuzz/corpus/<target>, the same directory scripts/fuzz.sh and check.sh's replay use, so what one
# night finds is the next night's starting point and check.sh's regression set. A crash ends a
# libFuzzer run; the target is then started again for the time left, so one crash does not end the
# night's run of that target. Crash, timeout, leak and OOM inputs go to OUT/<target>/ with libFuzzer's
# names (crash-<sha1> etc.), with the log of the run that found them.
#
# OUT/summary.tsv has one line per target: target, seconds, runs, executions, coverage edges, corpus
# inputs, crashes. Exit status: 0 with no crash, 1 if any target crashed or could not run.
# Every libFuzzer run goes through scripts/heavy.sh (the machine-wide lock), one target at a time;
# a long campaign holds that lock for its whole length.
#
# Reproduce a crash:   cd fuzz && cargo fuzz run -O <target> <OUT>/<target>/crash-...
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=scripts/env.sh
. "$ROOT/scripts/env.sh"
HEAVY="$ROOT/scripts/heavy.sh"
FUZZ_DIR="$(cd "${LTR_FUZZ_DIR:-$ROOT/fuzz}" && pwd)"

hours="${LTR_FUZZ_HOURS:-1}" secs="" out="" max_crashes=20
targets=()
while [ $# -gt 0 ]; do
  case "$1" in
    --hours) hours="$2"; shift 2 ;;
    --seconds) secs="$2"; shift 2 ;;
    --out) out="$2"; shift 2 ;;
    --max-crashes) max_crashes="$2"; shift 2 ;;
    -h|--help) sed -n '2,27p' "$0"; exit 0 ;;
    -*) echo "fuzz_nightly.sh: unknown option $1" >&2; exit 2 ;;
    *) targets+=("$1"); shift ;;
  esac
done
if [ -z "$secs" ]; then
  # Hours may be fractional (0.5); awk does the arithmetic, rounding to whole seconds.
  secs="$(awk -v h="$hours" 'BEGIN { if (h !~ /^[0-9]+(\.[0-9]+)?$/) exit 1; printf "%d", h * 3600 + 0.5 }')" \
    || { echo "fuzz_nightly.sh: --hours needs a number, got '$hours'" >&2; exit 2; }
fi
case "$secs" in ''|*[!0-9]*) echo "fuzz_nightly.sh: --seconds needs a whole number, got '$secs'" >&2; exit 2 ;; esac
[ "$secs" -gt 0 ] || { echo "fuzz_nightly.sh: the time per target must be above 0" >&2; exit 2; }
out="${out:-$FUZZ_DIR/artifacts/nightly-$(date -u +%Y-%m-%d)}"
mkdir -p "$out"
out="$(cd "$out" && pwd)"

# The same checks as fuzz.sh: never a silent skip.
channel="$(sed -n 's/^channel *= *"\(.*\)"/\1/p' "$FUZZ_DIR/rust-toolchain.toml")"
if [ -z "$channel" ] || ! grep -q "^$channel" <<<"$(rustup toolchain list 2>/dev/null)"; then
  echo "fuzz_nightly.sh: the pinned toolchain '${channel:-?}' is not installed (docs/FUZZING.md)" >&2
  exit 1
fi
command -v cargo-fuzz >/dev/null 2>&1 || { echo "fuzz_nightly.sh: cargo-fuzz is not installed" >&2; exit 1; }

cd "$FUZZ_DIR"
if [ ${#targets[@]} -eq 0 ]; then
  list="$(cargo fuzz list)"
  mapfile -t targets <<<"$list"
fi

HEAVY_LABEL=ltr-fuzz-nightly-build "$HEAVY" cargo fuzz build -O --sanitizer address
HEAVY_LABEL=ltr-fuzz-seeds "$HEAVY" cargo run --quiet --release --example seeds

summary="$out/summary.tsv"
printf 'target\tseconds\truns\texecutions\tedges\tcorpus\tcrashes\n' > "$summary"
echo "fuzz_nightly.sh: ${#targets[@]} targets, ${secs} s each, ASan; corpus fuzz/corpus/<target>, crashes in $out"
bad=()
for t in "${targets[@]}"; do
  mkdir -p "corpus/$t" "$out/$t"
  start=$(date +%s) runs=0 execs=0 edges=0 crashes=0
  while :; do
    left=$(( secs - ($(date +%s) - start) ))
    [ "$left" -gt 0 ] || break
    runs=$((runs + 1))
    log="$out/$t/run-$runs.log"
    echo "==> $t run $runs (${left} s left)"
    status=0
    HEAVY_LABEL="ltr-fuzz-nightly-$t" "$HEAVY" cargo fuzz run -O --sanitizer address "$t" "corpus/$t" -- \
      -max_total_time="$left" -max_len=65536 -rss_limit_mb=2048 -timeout=30 -print_final_stats=1 \
      -artifact_prefix="$out/$t/" >"$log" 2>&1 || status=$?
    e="$(sed -n 's/^stat::number_of_executed_units: *//p' "$log" | tail -1)"
    execs=$((execs + ${e:-0}))
    c="$(grep -oE 'cov: [0-9]+' "$log" | tail -1 | cut -d' ' -f2 || true)"
    if [ -n "$c" ] && [ "$c" -gt "$edges" ]; then edges="$c"; fi
    [ "$status" = 0 ] && break
    # libFuzzer names the input it saved ("Test unit written to <path>"): that is a crash, a
    # timeout, a leak or an out-of-memory. Non-zero with no saved input is a harness failure
    # (build, memory watchdog), not a finding.
    unit="$(sed -n 's/.*Test unit written to //p' "$log" | tail -1)"
    if [ -z "$unit" ]; then
      echo "    $t: run $runs failed without a saved input (exit $status): see $log" >&2
      bad+=("$t(error)")
      break
    fi
    crashes=$((crashes + 1))
    echo "    $t: crash found: $unit (log $log)" >&2
    grep -E "panicked|ERROR: |SUMMARY" "$log" | head -5 | sed 's/^/    /' >&2 || true
    if ! grep -q "INITED" "$log"; then
      # It crashed while loading its corpus: a stored input crashes, so every restart would too.
      echo "    $t: an input of corpus/$t crashes; not restarting it" >&2
      break
    fi
    if [ "$crashes" -ge "$max_crashes" ]; then
      echo "    $t: $crashes crashes, not restarting it tonight" >&2
      break
    fi
  done
  corpus_n="$(find "corpus/$t" -maxdepth 1 -type f | wc -l)"
  printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\n' "$t" "$(( $(date +%s) - start ))" "$runs" "$execs" "$edges" "$corpus_n" "$crashes" >> "$summary"
  [ "$crashes" -gt 0 ] && bad+=("$t($crashes)")
  echo "    $t: $execs executions, $edges edges, corpus $corpus_n, crashes $crashes"
done
echo
column -t -s $'\t' "$summary" 2>/dev/null || cat "$summary"
if [ ${#bad[@]} -gt 0 ]; then
  echo "fuzz_nightly.sh: FAILED: ${bad[*]}; inputs and logs in $out" >&2
  exit 1
fi
echo "fuzz_nightly.sh: no crashes; summary $summary"
