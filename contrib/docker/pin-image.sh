#!/usr/bin/env bash
# Pin the node image in the Umbrel and StartOS packages to a published image (docs/DOCKER.md):
#
#   contrib/docker/pin-image.sh TAG DIGEST     TAG is 0.1.1-p<patch>; DIGEST is sha256:<64 hex>, the digest the
#                                              publishing workflow prints in its summary
#   contrib/docker/pin-image.sh --check        fails while a package still holds the placeholder digest (all zeros)
#                                              or no pinned image at all: run it before publishing either package
#
# The files hold the image as `ghcr.io/lataris-network/lataris:<tag>@sha256:<digest>`; this rewrites that and
# nothing else. The packages' own versions (the Umbrel `version`, the StartOS `versions/current.ts`) are set by hand.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
files=(
  "$root/contrib/umbrel/lataris-node/docker-compose.yml"
  "$root/contrib/start9/startos/manifest/index.ts"
)
name='ghcr\.io/lataris-network/lataris'
ref="$name:[0-9A-Za-z._-]+@sha256:[0-9a-f]{64}"
zeros='sha256:0{64}'

if [ "${1:-}" = "--check" ]; then
  [ $# = 1 ] || { echo "usage: $0 --check" >&2; exit 2; }
  bad=0
  for f in "${files[@]}"; do
    if [ "$(grep -Ec "$ref" "$f")" != 1 ]; then
      echo "pin-image.sh: $f does not hold exactly one pinned image" >&2
      bad=1
    elif grep -Eq "$name:[0-9A-Za-z._-]+@$zeros" "$f"; then
      echo "pin-image.sh: $f still holds the placeholder digest" >&2
      bad=1
    fi
  done
  [ "$bad" = 0 ] && echo "pin-image.sh: both packages are pinned"
  exit "$bad"
fi

[ $# = 2 ] || { echo "usage: $0 TAG sha256:DIGEST | $0 --check" >&2; exit 2; }
tag="$1"
digest="$2"
[[ "$tag" =~ ^[0-9]+\.[0-9]+\.[0-9]+-p[0-9]+$ ]] || { echo "pin-image.sh: the tag is <version>-p<patch>, such as 0.1.1-p5 (not $tag)" >&2; exit 2; }
[[ "$digest" =~ ^sha256:[0-9a-f]{64}$ ]] || { echo "pin-image.sh: the digest is sha256: and 64 lower-case hex digits" >&2; exit 2; }
[[ "$digest" != "sha256:$(printf '0%.0s' $(seq 64))" ]] || { echo "pin-image.sh: that is the placeholder digest" >&2; exit 2; }

for f in "${files[@]}"; do
  [ "$(grep -Ec "$ref" "$f")" = 1 ] || { echo "pin-image.sh: $f does not hold exactly one pinned image" >&2; exit 1; }
  tmp="$(mktemp "$f.XXXXXX")"
  sed -E "s#($name):[0-9A-Za-z._-]+@sha256:[0-9a-f]{64}#\1:$tag@$digest#" "$f" >"$tmp"
  chmod --reference="$f" "$tmp"
  mv "$tmp" "$f"
  echo "pin-image.sh: $f -> $tag@$digest"
done
