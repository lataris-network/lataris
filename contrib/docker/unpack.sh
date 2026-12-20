#!/usr/bin/env bash
# The unpack stage of contrib/docker/Dockerfile: from a release's files to what the image holds.
#   unpack.sh RELEASE_DIR OUT_DIR           (RELEASE_VERSION, RELEASE_COMMIT, RELEASE_DATE and RELEASE_PATCH in the environment)
#
# RELEASE_DIR holds the Linux tarball, RELEASE.txt, SHA256SUMS and its signatures. The signatures are checked by
# contrib/docker/build.sh before the build (`scripts/release.sh --verify`: two valid ones, by distinct keys of
# contrib/release-signers), which needs ssh-keygen and the keys, neither in this base image. What this script checks is what
# makes the programs of the image the signed release's: the tarball and RELEASE.txt are the files SHA256SUMS names, with
# its hashes, and RELEASE.txt says the version, commit, date and patch the image's labels are made from.
# Nothing is fetched here; it runs with no network.
set -euo pipefail

dir="${1:?usage: unpack.sh RELEASE_DIR OUT_DIR}"
out="${2:?usage: unpack.sh RELEASE_DIR OUT_DIR}"
version="${RELEASE_VERSION:?}"
commit="${RELEASE_COMMIT:?}"
date="${RELEASE_DATE:?}"
patch="${RELEASE_PATCH:?}"
fail() { echo "unpack.sh: $*" >&2; exit 1; }

cd "$dir"
[ -s SHA256SUMS ] || fail "no SHA256SUMS in $dir"
tarball="lataris-${version}-x86_64-unknown-linux-gnu.tar.gz"
top="${tarball%.tar.gz}"

# The one line of SHA256SUMS that names a file, and the file's own hash against it.
check_listed() {
  local name="$1" re line
  re="$(printf '%s' "$name" | sed 's/[.]/\\./g')"
  line="$(grep -E "^[0-9a-f]{64}  (\./)?${re}\$" SHA256SUMS || true)"
  [ "$(printf '%s\n' "$line" | grep -c .)" = 1 ] || fail "SHA256SUMS does not name $name exactly once"
  printf '%s\n' "$line" | sed -E 's#  \./#  #' | sha256sum --strict -c - >/dev/null || fail "$name is not the file SHA256SUMS names"
  echo "unpack.sh: $name matches SHA256SUMS"
}
check_listed RELEASE.txt
check_listed "$tarball"

# RELEASE.txt agrees with what the labels will say.
field() { sed -n "s/^$1: //p" RELEASE.txt; }
[ "$(field version)" = "$version" ] || fail "RELEASE.txt says version $(field version), not $version"
[ "$(field commit)" = "$commit" ] || fail "RELEASE.txt says commit $(field commit), not $commit"
[ "$(field date)" = "$date" ] || fail "RELEASE.txt says date $(field date), not $date"
[ "$(field patch)" = "$patch" ] || fail "RELEASE.txt says patch $(field patch), not $patch"

mkdir -p "$out"
out="$(cd "$out" && pwd)"
programs=(latarisd lataris-cli ltr-walletd ltr-wallet-cli ltr-explorer)
members=("$top/LICENSE" "$top/web/explorer")
for p in "${programs[@]}"; do members+=("$top/bin/$p"); done
tar -xzf "$tarball" -C "$out" --strip-components=1 --no-same-owner "${members[@]}"

for p in "${programs[@]}"; do
  [ -x "$out/bin/$p" ] || fail "the tarball has no executable bin/$p"
done
[ -f "$out/web/explorer/index.html" ] || fail "the tarball has no web/explorer/index.html"
# Nothing else is in bin/: no miner, faucet, pool or maker.
[ "$(find "$out/bin" -type f | wc -l)" = "${#programs[@]}" ] || fail "bin/ holds more than the node's programs"

# The installed files' hashes, for `sha256sum -c` in the image: the programs of the release, byte for byte.
(
  cd "$out/bin" && sha256sum -- "${programs[@]}" | sed 's#  #  /usr/local/bin/#'
  cd "$out/web/explorer" && find . -type f -printf '%P\n' | LC_ALL=C sort | xargs -r -d '\n' sha256sum -- | sed 's#  #  /usr/share/lataris/explorer/#'
) >"$out/PROGRAMS.sha256"

# The release's own files that name and sign it (small): the signed sums and RELEASE.txt.
mkdir -p "$out/release"
cp RELEASE.txt SHA256SUMS "$out/release/"
for sig in SHA256SUMS.*.sig; do
  [ -e "$sig" ] && cp "$sig" "$out/release/"
done
echo "unpack.sh: $(wc -l <"$out/PROGRAMS.sha256") files of release $version patch $patch (commit ${commit:0:12}) are in $out"
