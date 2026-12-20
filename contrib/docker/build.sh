#!/usr/bin/env bash
# Build the node image from a release directory (docs/DOCKER.md, "Building and testing it").
#   contrib/docker/build.sh [--tag IMAGE] [--signers FILE] RELEASE_DIR
#
# RELEASE_DIR is a downloaded release, every file of it (for example `gh release download v0.1.1 --dir DIR`).
# It is checked first, as docs/RELEASE.md says, with `scripts/release.sh --verify`: every file against SHA256SUMS
# (and the macOS, Android and browser wallet lists), and two valid signatures by distinct keys of the signers
# file (default: contrib/release-signers of this checkout; use a checkout you already trust). Nothing is built
# from a release that fails. The few files the image needs are then copied to a build context of their own, and
# the image is built from them (contrib/docker/Dockerfile): its programs are the signed Linux tarball's, byte
# for byte. The release's version, commit, date and patch (RELEASE.txt) become the image's labels.
#
# Needs docker, ssh-keygen and python3. Writes the staged context under $TMPDIR (about the size of the Linux
# tarball, 100 MB) and removes it. Prints the image's ID, then what it was built from, on the last two lines.
# Docker pulls the base image (a digest of Dockerfile) when it is not in the local cache.
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
tag="lataris-node:local"
signers="$root/contrib/release-signers"
dir=""
while [ $# -gt 0 ]; do
  case "$1" in
    --tag) tag="${2:?--tag needs an image name}"; shift 2 ;;
    --signers) signers="${2:?--signers needs a file}"; shift 2 ;;
    -h | --help) sed -n '2,15p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    -*) echo "build.sh: unknown option $1" >&2; exit 2 ;;
    *) [ -z "$dir" ] || { echo "build.sh: one release directory only" >&2; exit 2; }; dir="$1"; shift ;;
  esac
done
[ -n "$dir" ] || { echo "usage: contrib/docker/build.sh [--tag IMAGE] [--signers FILE] RELEASE_DIR" >&2; exit 2; }
[ -d "$dir" ] || { echo "build.sh: $dir is not a directory" >&2; exit 2; }
dir="$(cd "$dir" && pwd)"
for tool in docker ssh-keygen python3; do
  command -v "$tool" >/dev/null || { echo "build.sh: $tool is needed" >&2; exit 1; }
done

echo "==> checking $dir (scripts/release.sh --verify)"
"$root/scripts/release.sh" --verify "$dir" --signers "$signers"

field() { sed -n "s/^$1: //p" "$dir/RELEASE.txt"; }
version="$(field version)"
commit="$(field commit)"
date="$(field date)"
patch="$(field patch)"
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "build.sh: RELEASE.txt: '$version' is not a version" >&2; exit 1; }
[[ "$commit" =~ ^[0-9a-f]{40}$ ]] || { echo "build.sh: RELEASE.txt: '$commit' is not a commit" >&2; exit 1; }
[[ "$date" =~ ^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}Z$ ]] || { echo "build.sh: RELEASE.txt: '$date' is not a date" >&2; exit 1; }
[[ "$patch" =~ ^[0-9]+$ ]] || { echo "build.sh: RELEASE.txt: '$patch' is not a patch number" >&2; exit 1; }
tarball="lataris-${version}-x86_64-unknown-linux-gnu.tar.gz"
[ -f "$dir/$tarball" ] || { echo "build.sh: $dir has no $tarball" >&2; exit 1; }

ctx="$(mktemp -d)"
trap 'rm -rf "$ctx"' EXIT
mkdir "$ctx/release"
cp --reflink=auto "$dir/$tarball" "$dir/RELEASE.txt" "$dir/SHA256SUMS" "$ctx/release/"
# The signatures of SHA256SUMS only (not of the macOS, Android, wallet or update lists).
for sig in "$dir"/SHA256SUMS.*.sig; do
  case "$(basename "$sig")" in
    SHA256SUMS.macos.*.sig | SHA256SUMS.android.*.sig | SHA256SUMS.wallet.*.sig | SHA256SUMS.wallet-testnet.*.sig) ;;
    *) cp "$sig" "$ctx/release/" ;;
  esac
done
cp "$root/contrib/docker/Dockerfile" "$root/contrib/docker/unpack.sh" "$root/contrib/docker/entrypoint.sh" "$ctx/"
# What was verified is what is staged: the copies are the files SHA256SUMS names.
for f in RELEASE.txt "$tarball"; do
  cmp -s "$dir/$f" "$ctx/release/$f" || { echo "build.sh: $f changed while it was copied" >&2; exit 1; }
done
cmp -s "$dir/SHA256SUMS" "$ctx/release/SHA256SUMS" || { echo "build.sh: SHA256SUMS changed while it was copied" >&2; exit 1; }

echo "==> building $tag from release $version, patch $patch, commit ${commit:0:12}"
docker build \
  --tag "$tag" \
  --build-arg "RELEASE_VERSION=$version" \
  --build-arg "RELEASE_COMMIT=$commit" \
  --build-arg "RELEASE_DATE=$date" \
  --build-arg "RELEASE_PATCH=$patch" \
  "$ctx"

id="$(docker image inspect --format '{{.Id}}' "$tag")"
echo "$id"
echo "built $tag: release $version patch $patch commit $commit"
