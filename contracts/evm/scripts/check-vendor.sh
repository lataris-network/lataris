#!/usr/bin/env bash
# Check the vendored libraries against the official releases they were copied from:
# OpenZeppelin Contracts v5.7.0 (used by SwapLock) and forge-std v1.17.0 (tests only).
#
#   contracts/evm/scripts/check-vendor.sh
#
# For each, downloads the release tarball, checks its sha256, and compares every file listed in
# the library's VENDORED.md byte for byte and against the recorded hash.
set -euo pipefail
HERE="$(cd "$(dirname "$0")/.." && pwd)"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
fail=0

# check <folder under lib/> <tarball URL> <tarball sha256> <top folder inside the tarball>
check() {
  local vendor="$HERE/lib/$1" url="$2" want="$3" top="$4"
  local work="$TMP/$1"
  mkdir -p "$work/x"
  curl -sSfL -o "$work/t.tar.gz" "$url"
  local got
  got="$(sha256sum "$work/t.tar.gz" | cut -d' ' -f1)"
  if [ "$got" != "$want" ]; then
    echo "check-vendor: $1: tarball sha256 $got, expected $want" >&2
    fail=1
    return
  fi
  tar -xzf "$work/t.tar.gz" -C "$work/x"
  local up="$work/x/$top" count=0 hash path
  # The hash list sits between the ``` fences of VENDORED.md.
  while read -r hash path; do
    count=$((count + 1))
    if ! cmp -s "$vendor/$path" "$up/$path"; then
      echo "check-vendor: $1/$path differs from the release" >&2
      fail=1
    fi
    if [ "$(sha256sum "$vendor/$path" | cut -d' ' -f1)" != "$hash" ]; then
      echo "check-vendor: $1/$path does not match its recorded sha256" >&2
      fail=1
    fi
  done < <(sed -n '/^```$/,/^```$/p' "$vendor/VENDORED.md" | grep -v '^```$')
  local present
  present="$(find "$vendor" -type f ! -name VENDORED.md | wc -l)"
  if [ "$present" -ne "$count" ]; then
    echo "check-vendor: $1: $present files vendored, $count listed" >&2
    fail=1
  fi
  echo "check-vendor: $1: $count files checked"
}

check openzeppelin-contracts \
  https://github.com/OpenZeppelin/openzeppelin-contracts/archive/refs/tags/v5.7.0.tar.gz \
  b22c8372c556d64b4f7d614e06e555e181fda90b23f7389ab9e807a5cf59d942 \
  openzeppelin-contracts-5.7.0
check forge-std \
  https://github.com/foundry-rs/forge-std/archive/refs/tags/v1.17.0.tar.gz \
  f104cf27931254c647377aa46e308189a694dbd207f9af2e891c2547e8c03300 \
  forge-std-1.17.0

if [ "$fail" -ne 0 ]; then
  exit 1
fi
echo "check-vendor: every vendored file equals its release"
