#!/usr/bin/env bash
# Check the vendored RandomX against its release (crates/ltr-randomx/VENDOR.md).
#
#   scripts/vendor_randomx.sh                 download the tarball, check its SHA-256, compare with the vendored copy
#   scripts/vendor_randomx.sh <tarball>       the same with a tarball already downloaded
#
# Fails unless the vendored src/ and LICENSE equal the tarball's except for the one salt line of configuration.h.
set -euo pipefail
# sha256sum on Linux, shasum on macOS.
sha256_check() { if command -v sha256sum >/dev/null 2>&1; then sha256sum -c -; else shasum -a 256 -c -; fi; }
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
VENDOR="$ROOT/crates/ltr-randomx/vendor/RandomX"
URL="https://github.com/tevador/RandomX/archive/refs/tags/v2.0.1.tar.gz"
SHA256="cfa62704ab3c2fe85128a9987055edac44d02c7fd284673dec45f4f1fac7935d"
TOP="RandomX-2.0.1"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
if [ $# -ge 1 ]; then
  cp "$1" "$work/randomx.tar.gz"
else
  curl --proto '=https' --tlsv1.2 -sSfL --retry 3 -o "$work/randomx.tar.gz" "$URL"
fi
echo "$SHA256  $work/randomx.tar.gz" | sha256_check >/dev/null || {
  echo "vendor_randomx.sh: the tarball's SHA-256 is not $SHA256" >&2
  exit 1
}
mkdir "$work/x"
tar -xzf "$work/randomx.tar.gz" -C "$work/x"

# Put the Lataris salt into the upstream copy; then the two trees must be identical.
cfg="$work/x/$TOP/src/configuration.h"
grep -qx '#define RANDOMX_ARGON_SALT         "RandomX\\x03"' "$cfg" || {
  echo "vendor_randomx.sh: the upstream salt line is not where it was" >&2
  exit 1
}
sed -i.orig 's|^#define RANDOMX_ARGON_SALT         "RandomX\\x03"$|#define RANDOMX_ARGON_SALT         "LTR/RandomX/1"|' "$cfg"
rm -f "$cfg.orig"

status=0
diff -r "$work/x/$TOP/src" "$VENDOR/src" || status=1
diff "$work/x/$TOP/LICENSE" "$VENDOR/LICENSE" || status=1
if [ "$status" -ne 0 ]; then
  echo "vendor_randomx.sh: the vendored RandomX differs from v2.0.1 beyond the salt line" >&2
  exit 1
fi
echo "vendor_randomx.sh: vendored RandomX = v2.0.1 ($SHA256) + the Lataris salt"
