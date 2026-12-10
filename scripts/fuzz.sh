#!/usr/bin/env bash
# Coverage-guided fuzzing (cargo-fuzz, libFuzzer + AddressSanitizer) of every decoder and P2P
# message: docs/FUZZING.md.
#
#   scripts/fuzz.sh [SECONDS_PER_TARGET] [TARGET...]     default: 60 s each, every target
#   scripts/fuzz.sh --replay [TARGET...]                 the regression check.sh runs: every input of
#                                                        corpus/<target> once (-runs=0), no fuzzing
#
# Builds with the nightly pinned in fuzz/rust-toolchain.toml, writes the seed corpus, then runs
# the targets one after another under scripts/heavy.sh. A crash leaves its input in
# fuzz/artifacts/<target>/ and the script exits non-zero.
#
# A missing pinned nightly or cargo-fuzz is an error (exit 1), never a silent skip. Only
# `LTR_SKIP_FUZZ=1 scripts/fuzz.sh --replay` skips the regression, and says so loudly.
# Nightly campaigns with hours per target: scripts/fuzz_nightly.sh.
#
# Environment (for the harness's own tests, scripts/fuzz_test.sh):
#   LTR_FUZZ_DIR      the cargo-fuzz workspace (default: fuzz/)
#   LTR_FUZZ_CORPUS   the directory holding one corpus directory per target (default: <workspace>/corpus)
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=scripts/env.sh
. "$ROOT/scripts/env.sh"
HEAVY="$ROOT/scripts/heavy.sh"
FUZZ_DIR="$(cd "${LTR_FUZZ_DIR:-$ROOT/fuzz}" && pwd)"
CORPUS="${LTR_FUZZ_CORPUS:-$FUZZ_DIR/corpus}"
CORPUS="$(mkdir -p "$CORPUS" && cd "$CORPUS" && pwd)"

mode=campaign
if [ "${1:-}" = "--replay" ]; then
  mode=replay
  shift
fi

if [ "$mode" = replay ] && [ "${LTR_SKIP_FUZZ:-}" = 1 ]; then
  {
    echo "!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!"
    echo "!!! FUZZ REGRESSION SKIPPED: LTR_SKIP_FUZZ=1 is set. No fuzz target was built or replayed."
    echo "!!! This run does NOT show that the fuzz targets build or that their corpora replay clean."
    echo "!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!"
  } >&2
  exit 0
fi

# The pinned nightly (fuzz/rust-toolchain.toml) and cargo-fuzz must both be there.
channel="$(sed -n 's/^channel *= *"\(.*\)"/\1/p' "$FUZZ_DIR/rust-toolchain.toml")"
missing=()
[ -n "$channel" ] || missing+=("a channel in $FUZZ_DIR/rust-toolchain.toml")
if [ -n "$channel" ] && ! grep -q "^$channel" <<<"$(rustup toolchain list 2>/dev/null)"; then
  missing+=("the toolchain $channel (rustup toolchain install $channel --profile minimal)")
fi
command -v cargo-fuzz >/dev/null 2>&1 || missing+=("cargo-fuzz (cargo install --locked cargo-fuzz)")
if [ ${#missing[@]} -gt 0 ]; then
  echo "fuzz.sh: cannot fuzz, missing: ${missing[*]}" >&2
  echo "fuzz.sh: install them (docs/FUZZING.md), or for check.sh only set LTR_SKIP_FUZZ=1 to skip on purpose" >&2
  exit 1
fi

cd "$FUZZ_DIR"
if [ "$mode" = campaign ]; then
  secs="${1:-60}"
  shift || true
fi
targets=("$@")
if [ ${#targets[@]} -eq 0 ]; then
  list="$(cargo fuzz list)"            # a failure here stops the script (set -e)
  mapfile -t targets <<<"$list"
fi
[ ${#targets[@]} -gt 0 ] && [ -n "${targets[0]}" ] || { echo "fuzz.sh: no fuzz targets in $FUZZ_DIR" >&2; exit 1; }

HEAVY_LABEL=ltr-fuzz-build "$HEAVY" cargo fuzz build -O
HEAVY_LABEL=ltr-fuzz-seeds "$HEAVY" cargo run --quiet --release --example seeds

# Inputs up to 64 KiB: room for blocks of signed transactions (5 KB each) and P2P messages.
# Each run writes its whole output to a log file and its exit status is checked directly: no pipe
# can hide a crash.
failed=()
for t in "${targets[@]}"; do
  mkdir -p "$CORPUS/$t" "artifacts/$t"
  if [ "$mode" = replay ]; then
    log="artifacts/$t/last-replay.log"
    n="$(find "$CORPUS/$t" -maxdepth 1 -type f | wc -l)"
    if HEAVY_LABEL="ltr-fuzz-$t" "$HEAVY" cargo fuzz run -O "$t" "$CORPUS/$t" -- \
        -runs=0 -max_len=65536 -rss_limit_mb=2048 -timeout=60 >"$log" 2>&1; then
      echo "    $t: $n inputs replayed clean ($(tail -1 "$log"))"
    else
      echo "    FAILED: $t ($n inputs): see $FUZZ_DIR/$log and $FUZZ_DIR/artifacts/$t/" >&2
      grep -E "panicked|ERROR: |SUMMARY|Test unit written" "$log" | head -8 | sed 's/^/    /' >&2 || true
      failed+=("$t")
    fi
    continue
  fi
  log="artifacts/$t/last-run.log"
  echo "==> $t (${secs} s)"
  if HEAVY_LABEL="ltr-fuzz-$t" "$HEAVY" cargo fuzz run -O "$t" "$CORPUS/$t" -- \
      -max_total_time="$secs" -max_len=65536 -rss_limit_mb=2048 -timeout=10 \
      -print_final_stats=1 >"$log" 2>&1; then
    grep -E "^stat::number_of_executed_units|^stat::peak_rss_mb|cov: " "$log" | tail -3 | sed 's/^/    /' || true
  else
    echo "    FAILED: see fuzz/$log and fuzz/artifacts/$t/" >&2
    grep -E "panicked|ERROR: |SUMMARY" "$log" | head -5 | sed 's/^/    /' >&2 || true
    failed+=("$t")
  fi
done
if [ ${#failed[@]} -gt 0 ]; then
  echo "fuzz.sh: crashes in: ${failed[*]}" >&2
  exit 1
fi
if [ "$mode" = replay ]; then
  echo "fuzz.sh --replay: ${#targets[@]} targets, every corpus input replayed, no crashes"
else
  echo "fuzz.sh: ${#targets[@]} targets, ${secs} s each, no crashes"
fi
