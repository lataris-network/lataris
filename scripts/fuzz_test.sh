#!/usr/bin/env bash
# Tests of the fuzz harness itself (scripts/fuzz.sh, scripts/fuzz_nightly.sh): docs/FUZZING.md.
#
#   scripts/fuzz_test.sh            fast: a missing nightly or cargo-fuzz fails, LTR_SKIP_FUZZ=1 skips loudly,
#                                   bad arguments to fuzz_nightly.sh are refused (no build; check.sh runs this)
#   scripts/fuzz_test.sh --crash    also: build a throwaway cargo-fuzz workspace with one target that
#                                   crashes on a marker input, then require `fuzz.sh --replay` to pass on
#                                   a clean corpus and to FAIL once a crashing input is added, and
#                                   fuzz_nightly.sh to keep the crash it finds (needs the pinned nightly)
#
# Everything is written to a temporary directory that is deleted at the end; nothing in fuzz/ changes.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=scripts/env.sh
. "$ROOT/scripts/env.sh"
# `LTR_SKIP_FUZZ=1 scripts/check.sh` exports the skip to this script too. Every case below except case 1
# needs fuzz.sh to run its real checks, so the inherited value is dropped here; case 1 sets it itself.
unset LTR_SKIP_FUZZ
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
fails=0
ok() { echo "ok   $*"; }
bad() { echo "FAIL $*" >&2; fails=$((fails + 1)); }

# expect STATUS PATTERN DESCRIPTION -- command...: the command exits with STATUS and its output matches PATTERN.
expect() {
  local want="$1" pattern="$2" what="$3"
  shift 4
  local got=0
  "$@" >"$tmp/out" 2>&1 || got=$?
  if [ "$got" = "$want" ] && grep -qE "$pattern" "$tmp/out"; then
    ok "$what"
  else
    bad "$what: exit $got (wanted $want), output:"
    sed 's/^/     /' "$tmp/out" >&2
  fi
}

# 1. LTR_SKIP_FUZZ=1 skips the replay, and says so.
expect 0 "FUZZ REGRESSION SKIPPED" "LTR_SKIP_FUZZ=1 skips the replay loudly" -- \
  env LTR_SKIP_FUZZ=1 "$ROOT/scripts/fuzz.sh" --replay

# 2. The pinned nightly missing: an empty rustup home has no toolchains at all.
mkdir -p "$tmp/empty-rustup"
expect 1 "missing: the toolchain nightly-" "a missing pinned nightly fails the replay" -- \
  env RUSTUP_HOME="$tmp/empty-rustup" "$ROOT/scripts/fuzz.sh" --replay
expect 1 "pinned toolchain .* is not installed" "a missing pinned nightly fails the nightly campaign" -- \
  env RUSTUP_HOME="$tmp/empty-rustup" "$ROOT/scripts/fuzz_nightly.sh" --seconds 1

# 3. cargo-fuzz missing: a HOME whose ~/.cargo/bin has rustup's proxies but no cargo-fuzz, and a PATH
#    without the real ~/.cargo/bin. RUSTUP_HOME and CARGO_HOME stay the real ones, so rustup works.
real_bin="$HOME/.cargo/bin"
mkdir -p "$tmp/home/.cargo/bin"
for b in rustup cargo rustc; do
  [ -e "$real_bin/$b" ] && ln -s "$real_bin/$b" "$tmp/home/.cargo/bin/$b"
done
expect 1 "missing: .*cargo-fuzz" "a missing cargo-fuzz fails the replay" -- \
  env HOME="$tmp/home" PATH="/usr/local/bin:/usr/bin:/bin" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}" \
  CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" "$ROOT/scripts/fuzz.sh" --replay

# 4. fuzz_nightly.sh refuses nonsense durations before doing anything.
expect 2 "needs a number" "fuzz_nightly.sh refuses --hours abc" -- "$ROOT/scripts/fuzz_nightly.sh" --hours abc
expect 2 "above 0" "fuzz_nightly.sh refuses --seconds 0" -- "$ROOT/scripts/fuzz_nightly.sh" --seconds 0

# 4b. The documented skip path, `LTR_SKIP_FUZZ=1 scripts/check.sh`, runs this script with the variable
#     exported: the fast cases must still pass then. (One level deep: the inner run skips this case.)
if [ -z "${LTR_FUZZ_TEST_INNER:-}" ]; then
  expect 0 "fuzz_test.sh: all passed" "the fast cases pass with LTR_SKIP_FUZZ=1 exported (as check.sh does)" -- \
    env LTR_SKIP_FUZZ=1 LTR_FUZZ_TEST_INNER=1 "$ROOT/scripts/fuzz_test.sh"
fi

if [ "${1:-}" = "--crash" ]; then
  # 5. A real libFuzzer target, built with the pinned nightly, that panics on one marker input.
  # cargo-fuzz finds its workspace as the `fuzz/` directory of a cargo project, as in this repository.
  ws="$tmp/proj/fuzz"
  mkdir -p "$ws/fuzz_targets" "$ws/examples" "$ws/src" "$tmp/proj/src"
  printf '[package]\nname = "ltr-fuzz-probe-parent"\nversion = "0.0.0"\nedition = "2024"\n\n[workspace]\n' \
    >"$tmp/proj/Cargo.toml"
  : >"$tmp/proj/src/lib.rs"
  cp "$ROOT/fuzz/rust-toolchain.toml" "$ws/"
  libfuzzer="$(sed -n '/^name = "libfuzzer-sys"/{n;s/^version = "\(.*\)"/\1/p}' "$ROOT/fuzz/Cargo.lock")"
  cat >"$ws/Cargo.toml" <<EOF
[package]
name = "ltr-fuzz-probe"
version = "0.0.0"
publish = false
edition = "2024"

[package.metadata]
cargo-fuzz = true

[workspace]
members = ["."]

[dependencies]
libfuzzer-sys = "=$libfuzzer"

[[bin]]
name = "crash_probe"
path = "fuzz_targets/crash_probe.rs"
test = false
doc = false
bench = false
EOF
  echo "" >"$ws/src/lib.rs"
  cat >"$ws/fuzz_targets/crash_probe.rs" <<'EOF'
#![no_main]
libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    // The marker for the replay test; the two-byte prefix is one libFuzzer finds within seconds.
    if data.starts_with(b"LTR-INJECTED-CRASH") || data.starts_with(&[0xAB, 0xCD]) {
        panic!("injected crash input");
    }
});
EOF
  cat >"$ws/examples/seeds.rs" <<'EOF'
fn main() {
    std::fs::create_dir_all("corpus/crash_probe").expect("corpus dir");
    std::fs::write("corpus/crash_probe/seed-harmless", b"harmless").expect("seed");
}
EOF
  corpus="$tmp/corpus"
  mkdir -p "$corpus/crash_probe"
  printf 'nothing to see' >"$corpus/crash_probe/clean-1"
  expect 0 "1 targets, every corpus input replayed, no crashes" "replay passes over a clean corpus" -- \
    env LTR_FUZZ_DIR="$ws" LTR_FUZZ_CORPUS="$corpus" "$ROOT/scripts/fuzz.sh" --replay
  printf 'LTR-INJECTED-CRASH and more' >"$corpus/crash_probe/injected"
  expect 1 "crashes in: crash_probe" "replay FAILS once a crashing input is in the corpus" -- \
    env LTR_FUZZ_DIR="$ws" LTR_FUZZ_CORPUS="$corpus" "$ROOT/scripts/fuzz.sh" --replay
  if grep -q "injected crash input" "$ws/artifacts/crash_probe/last-replay.log"; then
    ok "the replay log shows the panic"
  else
    bad "the replay log does not show the panic"
  fi
  # The nightly campaign from a clean corpus finds the two-byte crash by fuzzing, keeps the input,
  # starts the target again, finds it again, and stops at --max-crashes.
  mkdir -p "$ws/corpus/crash_probe"
  expect 1 "FAILED: crash_probe\(2\)" "fuzz_nightly.sh keeps the crash, restarts the target, and fails" -- \
    env LTR_FUZZ_DIR="$ws" "$ROOT/scripts/fuzz_nightly.sh" --seconds 120 --max-crashes 2 --out "$tmp/night"
  if compgen -G "$tmp/night/crash_probe/crash-*" >/dev/null && grep -qE '^crash_probe.*\b2$' "$tmp/night/summary.tsv"; then
    ok "the crash input and the summary (2 crashes) are kept in --out"
  else
    bad "no crash input or summary in --out"
    cat "$tmp/night/summary.tsv" >&2 || true
  fi
  # A stored input that crashes: the first run crashes while loading the corpus; no restart loop.
  cp "$corpus/crash_probe/injected" "$ws/corpus/crash_probe/"
  expect 1 "crashes; not restarting it" "fuzz_nightly.sh does not loop on a crashing corpus input" -- \
    env LTR_FUZZ_DIR="$ws" "$ROOT/scripts/fuzz_nightly.sh" --seconds 60 --max-crashes 5 --out "$tmp/night2"
fi

if [ "$fails" -gt 0 ]; then
  echo "fuzz_test.sh: $fails FAILED" >&2
  exit 1
fi
echo "fuzz_test.sh: all passed"
