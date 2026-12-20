#!/usr/bin/env bash
# Upstream's own test program, as a third check of the vendored RandomX (crates/ltr-randomx/VENDOR.md): builds
# RandomX's src/tests/tests.cpp from the vendored sources with the upstream salt put back, using exactly the files and
# flags of crates/ltr-randomx/build.rs (which writes them to build_flags.txt), and runs it. Its version 2 hash tests
# (interpreter and JIT, 1a–1e and 2a–2e) then check this build of the code against upstream's published answers.
#
#   scripts/randomx_upstream_vectors.sh            build ltr-randomx first (through scripts/heavy.sh), then the tests
#   scripts/randomx_upstream_vectors.sh --skip-build   use the flags of the last release build
#
# Needs a C and a C++ compiler (cc/c++, or CC/CXX).
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
# shellcheck source=scripts/env.sh
. scripts/env.sh

# --skip-build: use the flags of the last release build of ltr-randomx (it must be current).
if [ "${1:-}" != "--skip-build" ]; then
  HEAVY_LABEL=rx-upstream scripts/heavy.sh cargo build --locked -q -p ltr-randomx --release
fi
# The newest build_flags.txt of an ltr-randomx build script (cargo's build-directory layout varies by version).
# (find -printf is GNU only: macOS's find lists, ls -t orders.)
candidates="$(find target/release/build -path '*ltr-randomx*' -name build_flags.txt 2>/dev/null || true)"
flags_file=""
if [ -n "$candidates" ]; then
  # shellcheck disable=SC2086
  flags_file="$(ls -t $candidates | head -1)"
fi
[ -n "$flags_file" ] || { echo "randomx_upstream_vectors.sh: build_flags.txt not found" >&2; exit 1; }

CC="${CC:-cc}"
CXX="${CXX:-c++}"
work="$ROOT/target/randomx-upstream"
rm -rf "$work"
mkdir -p "$work/src" "$work/obj"
cp -r crates/ltr-randomx/vendor/RandomX/src/. "$work/src/"
# Upstream's salt, so upstream's answers apply.
sed -i.orig 's|^#define RANDOMX_ARGON_SALT         "LTR/RandomX/1"$|#define RANDOMX_ARGON_SALT         "RandomX\\x03"|' "$work/src/configuration.h"
rm -f "$work/src/configuration.h.orig"
grep -q 'RandomX\\x03' "$work/src/configuration.h" || { echo "randomx_upstream_vectors.sh: salt line not found" >&2; exit 1; }

read -r -a all_flags <<<"$(sed -n 's/^all //p' "$flags_file")"
# Hardening flags go on C and C++ files only, never the JIT's assembly (an older build_flags.txt has no such line).
read -r -a harden_flags <<<"$(sed -n 's/^harden *//p' "$flags_file")"
objs=()
i=0
while read -r kind file extra; do
  [ "$kind" = src ] || continue
  read -r -a extra_flags <<<"${extra:-}"
  obj="$work/obj/$i.o"
  i=$((i + 1))
  case "$file" in
    *.cpp) "$CXX" -std=c++11 -c "${all_flags[@]}" ${harden_flags[@]+"${harden_flags[@]}"} ${extra_flags[@]+"${extra_flags[@]}"} -I "$work/src" "$work/src/$file" -o "$obj" ;;
    *.c) "$CC" -c "${all_flags[@]}" ${harden_flags[@]+"${harden_flags[@]}"} ${extra_flags[@]+"${extra_flags[@]}"} -I "$work/src" "$work/src/$file" -o "$obj" ;;
    *) "$CC" -c "${all_flags[@]}" ${extra_flags[@]+"${extra_flags[@]}"} -I "$work/src" "$work/src/$file" -o "$obj" ;;
  esac
  objs+=("$obj")
done <"$flags_file"
# tests.cpp uses assert() for its checks: built without NDEBUG so a wrong answer stops it.
tests_flags=()
for f in "${all_flags[@]}"; do [ "$f" = "-DNDEBUG" ] || tests_flags+=("$f"); done
"$CXX" -std=c++11 "${tests_flags[@]}" -I "$work/src" "$work/src/tests/tests.cpp" "${objs[@]}" -o "$work/randomx-tests" -lpthread

"$work/randomx-tests" | tee "$work/result.txt"
grep -q "All tests PASSED" "$work/result.txt" || { echo "randomx_upstream_vectors.sh: upstream's tests did not all pass" >&2; exit 1; }
# The version 2 answers must have been checked, not skipped: five by the interpreter, and five by the JIT where this
# architecture has one.
v2_interp="$(grep -c 'Hash test 1[a-e] (interpreter v2).*PASSED' "$work/result.txt" || true)"
v2_jit="$(grep -c 'Hash test 2[a-e] (compiler v2).*PASSED' "$work/result.txt" || true)"
[ "$v2_interp" -eq 5 ] || { echo "randomx_upstream_vectors.sh: $v2_interp of 5 interpreter v2 vectors passed" >&2; exit 1; }
case "$(uname -m)" in
  x86_64 | amd64 | aarch64 | arm64)
    [ "$v2_jit" -eq 5 ] || { echo "randomx_upstream_vectors.sh: $v2_jit of 5 JIT v2 vectors passed" >&2; exit 1; } ;;
esac
echo "randomx_upstream_vectors.sh: v2 vectors: interpreter $v2_interp/5, JIT $v2_jit/5"
echo "randomx_upstream_vectors.sh: upstream's test program passes on the vendored sources with build.rs's flags"
