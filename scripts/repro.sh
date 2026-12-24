#!/usr/bin/env bash
# Reproducible builds (docs/TESTING.md): build the release binaries twice from one commit, in two directories
# with different paths and separate target directories, and require identical bytes. As in a release, the pay page that
# ltr-walletd embeds is built first, in each directory: Node.js and pnpm are needed (the versions of
# .github/workflows/check.yml).
#
# Usage: scripts/repro.sh [COMMIT]   (default HEAD; uncommitted changes are not part of the build)
# Each build runs under scripts/heavy.sh. Exit status 1 if any binary differs.
set -euo pipefail
cd "$(dirname "$0")/.."
# shellcheck source=scripts/env.sh
. scripts/env.sh
# shellcheck source=scripts/release-env.sh
. scripts/release-env.sh

rev="$(git rev-parse "${1:-HEAD}^{commit}")"
work="${REPRO_DIR:-$PWD/target/repro}"
command -v pnpm >/dev/null || { echo "repro.sh: pnpm is needed for the pay page that ltr-walletd embeds" >&2; exit 2; }
export LTR_PAY_PAGE=required
rm -rf "$work"
for side in first second-build; do
  src="$work/$side/src-$side"
  mkdir -p "$src"
  git archive "$rev" | tar -x -C "$src"
  echo "==> build $side of ${rev:0:12} in $src"
  HEAVY_LABEL="repro-$side" scripts/heavy.sh bash -c "$(declare -f release_remap_check release_build); $(declare -f release_pay_page_build)
    release_pay_page_build '$src' && release_build '$src' '$work/$side/target'"
  release_pay_page_check "$src" "$work/$side/target/release/ltr-walletd"
done

status=0
for b in "${RELEASE_BINS[@]}"; do
  one="$(sha256sum < "$work/first/target/release/$b" | cut -d' ' -f1)"
  two="$(sha256sum < "$work/second-build/target/release/$b" | cut -d' ' -f1)"
  if [ "$one" = "$two" ]; then
    echo "same      $one  $b"
  else
    echo "DIFFERENT $one $two  $b"
    status=1
  fi
done
[ "$status" = 0 ] && echo "repro.sh: every release binary of ${rev:0:12} is reproducible" || echo "repro.sh: NOT reproducible"
exit "$status"
