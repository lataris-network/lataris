#!/usr/bin/env bash
# Tests of `scripts/release.sh --verify` (docs/RELEASE.md, "Checking one") with throwaway SSH keys
# made in a temporary directory, deleted at the end. No key is ever written to the repository.
#
#   scripts/release_test.sh        (check.sh runs it)
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
fails=0
ok() { echo "ok   $*"; }
bad() { echo "FAIL $*" >&2; fails=$((fails + 1)); }

# expect STATUS PATTERN DESCRIPTION -- release.sh arguments...
expect() {
  local want="$1" pattern="$2" what="$3"
  shift 4
  local got=0
  "$ROOT/scripts/release.sh" "$@" >"$tmp/out" 2>&1 || got=$?
  if [ "$got" = "$want" ] && grep -qE "$pattern" "$tmp/out"; then
    ok "$what"
  else
    bad "$what: exit $got (wanted $want), output:"
    sed 's/^/     /' "$tmp/out" >&2
  fi
}

for k in alice bob carol; do
  ssh-keygen -q -t ed25519 -N '' -C "throwaway-$k" -f "$tmp/$k"
done
signer_line() { echo "$1 namespaces=\"lataris-release\" $(cut -d' ' -f1,2 "$tmp/$2.pub")"; }
sign() {   # sign DIR KEY NAME [NAMESPACE]
  ssh-keygen -Y sign -q -f "$tmp/$2" -n "${4:-lataris-release}" "$1/SHA256SUMS"
  mv "$1/SHA256SUMS.sig" "$1/SHA256SUMS.$3.sig"
}
release() {   # a fresh release directory with two files and their SHA256SUMS
  rm -rf "$1" && mkdir -p "$1"
  printf 'pretend archive\n' >"$1/lataris-0.1.0-x86_64-unknown-linux-gnu.tar.gz"
  printf '{"bomFormat":"CycloneDX"}\n' >"$1/lataris-0.1.0.cdx.json"
  (cd "$1" && sha256sum lataris-0.1.0-x86_64-unknown-linux-gnu.tar.gz lataris-0.1.0.cdx.json >SHA256SUMS)
}

# The repository's own list is empty today: --verify must refuse with a clear message.
release "$tmp/r0"
sign "$tmp/r0" alice alice
sign "$tmp/r0" bob bob
if grep -qvE '^[[:space:]]*(#|$)' "$ROOT/contrib/release-signers"; then
  ok "contrib/release-signers lists keys now (the empty-list case is tested on a copy below)"
else
  expect 1 "lists no keys" "the repository's empty contrib/release-signers fails clearly" -- --verify "$tmp/r0"
fi
grep -E '^[[:space:]]*#' "$ROOT/contrib/release-signers" >"$tmp/empty-signers" || true
expect 1 "lists no keys" "a signers file with comments only fails clearly" -- \
  --verify "$tmp/r0" --signers "$tmp/empty-signers"

{ signer_line alice alice; signer_line bob bob; } >"$tmp/signers"

release "$tmp/r1"
sign "$tmp/r1" alice alice
sign "$tmp/r1" bob bob
expect 0 "OK: .*2 distinct keys" "two valid signatures by two listed keys pass" -- \
  --verify "$tmp/r1" --signers "$tmp/signers"

release "$tmp/r2"
sign "$tmp/r2" alice alice
expect 1 "from 1 distinct key" "one signature is not enough" -- --verify "$tmp/r2" --signers "$tmp/signers"
expect 0 "OK" "one signature passes with --min-signers 1" -- \
  --verify "$tmp/r2" --signers "$tmp/signers" --min-signers 1

release "$tmp/r3"
sign "$tmp/r3" alice alice
sign "$tmp/r3" carol carol
expect 1 "SHA256SUMS.carol.sig: NOT a valid signature" "a key not in the list does not count" -- \
  --verify "$tmp/r3" --signers "$tmp/signers"

# One key under two names, signing twice under both names: still one key.
{ signer_line alice alice; signer_line mallory alice; } >"$tmp/signers-dup"
release "$tmp/r4"
sign "$tmp/r4" alice alice
sign "$tmp/r4" alice mallory
expect 1 "from 1 distinct key" "one key listed under two names counts once" -- \
  --verify "$tmp/r4" --signers "$tmp/signers-dup"

# A file changed after signing.
release "$tmp/r5"
sign "$tmp/r5" alice alice
sign "$tmp/r5" bob bob
printf 'tampered\n' >>"$tmp/r5/lataris-0.1.0.cdx.json"
expect 1 "do not match SHA256SUMS" "a file changed after signing fails" -- --verify "$tmp/r5" --signers "$tmp/signers"

# SHA256SUMS itself changed after signing: the hashes match the files, the signatures do not.
release "$tmp/r6"
sign "$tmp/r6" alice alice
sign "$tmp/r6" bob bob
printf 'extra\n' >"$tmp/r6/extra"
(cd "$tmp/r6" && sha256sum extra >>SHA256SUMS)
expect 1 "from 0 distinct key" "a SHA256SUMS changed after signing fails" -- --verify "$tmp/r6" --signers "$tmp/signers"

# A signature made for another namespace.
release "$tmp/r7"
sign "$tmp/r7" alice alice
sign "$tmp/r7" bob bob file
expect 1 "SHA256SUMS.bob.sig: NOT a valid signature" "a signature in another namespace does not count" -- \
  --verify "$tmp/r7" --signers "$tmp/signers"

# A key whose line restricts it to another namespace.
{ signer_line alice alice; echo "bob namespaces=\"git\" $(cut -d' ' -f1,2 "$tmp/bob.pub")"; } >"$tmp/signers-ns"
expect 1 "from 1 distinct key" "a key allowed only for another namespace does not count" -- \
  --verify "$tmp/r1" --signers "$tmp/signers-ns"

# A missing file named in SHA256SUMS.
release "$tmp/r8"
sign "$tmp/r8" alice alice
sign "$tmp/r8" bob bob
rm "$tmp/r8/lataris-0.1.0.cdx.json"
expect 1 "do not match SHA256SUMS" "a file missing from the release fails" -- --verify "$tmp/r8" --signers "$tmp/signers"

# A file SHA256SUMS does not name, added next to a correctly signed release (a mirror's install.sh, a
# second archive, one in a subdirectory): no signature covers it, so the directory is not OK.
release "$tmp/r9"
sign "$tmp/r9" alice alice
sign "$tmp/r9" bob bob
printf '#!/bin/sh\necho owned\n' >"$tmp/r9/install.sh"
expect 1 "does not name" "an extra file next to the signed ones fails" -- \
  --verify "$tmp/r9" --signers "$tmp/signers"
grep -q "install.sh" "$tmp/out" && ok "the extra file is named" || bad "the extra file is not named"
rm "$tmp/r9/install.sh"
mkdir -p "$tmp/r9/more"
printf 'pretend archive\n' >"$tmp/r9/more/lataris-0.1.0-aarch64-unknown-linux-gnu.tar.gz"
expect 1 "does not name" "an extra file in a subdirectory fails" -- --verify "$tmp/r9" --signers "$tmp/signers"
rm -r "$tmp/r9/more"
expect 0 "OK: .*2 distinct keys" "the same release without the extra files passes" -- \
  --verify "$tmp/r9" --signers "$tmp/signers"

# ---- what a release holds and how it is packed (scripts/release-env.sh, release.sh; nothing is built) -----
# shellcheck source=scripts/release-env.sh
. "$ROOT/scripts/release-env.sh"

# A release of the new shape (the server tarball, the point of sale, both installers, SBOM) verifies.
full="$tmp/full"
mkdir -p "$full"
for f in lataris-0.1.0-x86_64-unknown-linux-gnu.tar.gz lataris-pos-0.1.0.tar.gz \
  Lataris_0.1.0_amd64.deb Lataris_0.1.0_amd64.AppImage lataris-0.1.0.cdx.json; do
  printf 'pretend %s\n' "$f" >"$full/$f"
done
(cd "$full" && find . -maxdepth 1 -type f ! -name SHA256SUMS -printf '%P\n' | LC_ALL=C sort | xargs -d '\n' sha256sum >SHA256SUMS)
sign "$full" alice alice
sign "$full" bob bob
expect 0 "OK: .*2 distinct keys" "a release with the installers and the point of sale verifies" -- \
  --verify "$full" --signers "$tmp/signers"

# Every binary of the workspace ships, and nothing else.
if command -v cargo >/dev/null; then
  have_bins="$(printf '%s\n' "${RELEASE_BINS[@]}" | LC_ALL=C sort)"
  workspace_bins="$(cd "$ROOT" && cargo metadata --no-deps --format-version 1 --offline 2>/dev/null |
    python3 -I -c 'import json, sys
m = json.load(sys.stdin)
print("\n".join(sorted(t["name"] for p in m["packages"] for t in p["targets"] if "bin" in t["kind"])))' || true)"
  if [ -n "$workspace_bins" ] && [ "$have_bins" = "$workspace_bins" ]; then
    ok "RELEASE_BINS is every binary of the workspace ($(echo "$have_bins" | wc -l))"
  else
    bad "RELEASE_BINS ($(echo $have_bins)) is not the workspace's binaries ($(echo $workspace_bins))"
  fi
else
  echo "skip RELEASE_BINS against cargo metadata: cargo is not installed"
fi
for w in "${RELEASE_WEB[@]}"; do
  [ -f "$ROOT/${w#*:}/package.json" ] && ok "web/${w%%:*} is built from ${w#*:}" || bad "web/${w%%:*}: no ${w#*:}/package.json"
done

# The website's links: defaults without site.env, its values with one, and a file that is read, never run.
[ "$(release_site_env "$tmp/no-such-site.env")" = "$(printf '%s\n' "${RELEASE_SITE_DEFAULTS[@]}")" ] &&
  ok "without contrib/deploy/site.env the website gets the documented defaults" ||
  bad "release_site_env without a file: $(release_site_env "$tmp/no-such-site.env" | tr '\n' ' ')"
cat >"$tmp/site.env" <<'EOF'
# the deploy kit's settings
LTR_DOMAIN=example.org
VITE_LTR_SOURCE_BASE="https://git.example.org/lataris/blob/main/"
  export VITE_LTR_EXPLORER_URL='https://explorer.example.org:8443/x/'
EOF
want="$(printf 'VITE_LTR_SOURCE_BASE=https://git.example.org/lataris/blob/main/\nVITE_LTR_EXPLORER_URL=https://explorer.example.org:8443/x/\nVITE_LTR_STATUS_URL=https://status.lataris.com/status.json\nLTR_WEBSITE_URL=https://lataris.com/')"
[ "$(release_site_env "$tmp/site.env")" = "$want" ] && ok "site.env's values (quoted, exported) reach the website build" ||
  bad "release_site_env read: $(release_site_env "$tmp/site.env" | tr '\n' ' ')"
# The deploy kit's form: host names, from which the addresses follow; an address given outright wins.
# The documentation has no host (it is in the public repository): an old DOCS_HOST line changes nothing.
printf 'DOMAIN=example.net\nWEBSITE_HOST=example.net\nDOCS_HOST=docs.example.net\nEXPLORER_HOST=explorer.example.net\nSTATUS_HOST=status.example.net\nVITE_LTR_EXPLORER_URL=https://scan.example.net/\n' >"$tmp/hosts.env"
want="$(printf 'VITE_LTR_SOURCE_BASE=https://github.com/lataris-network/lataris/blob/main/\nVITE_LTR_EXPLORER_URL=https://scan.example.net/\nVITE_LTR_STATUS_URL=https://status.example.net/status.json\nLTR_WEBSITE_URL=https://example.net/')"
[ "$(release_site_env "$tmp/hosts.env")" = "$want" ] && ok "site.env's EXPLORER_HOST, STATUS_HOST and WEBSITE_HOST give the addresses; the documentation links go to the repository" ||
  bad "release_site_env with hosts: $(release_site_env "$tmp/hosts.env" | tr '\n' ' ')"
# The website's build gets its base and every one of those addresses, LTR_WEBSITE_URL included (its
# canonical addresses, sitemap.xml and robots.txt), and release.sh builds it with exactly that.
got="$(release_website_env "$(release_site_env "$tmp/hosts.env")")"
[ "$got" = "LTR_SITE_BASE=/ VITE_LTR_SOURCE_BASE=https://github.com/lataris-network/lataris/blob/main/ VITE_LTR_EXPLORER_URL=https://scan.example.net/ VITE_LTR_STATUS_URL=https://status.example.net/status.json LTR_WEBSITE_URL=https://example.net/" ] &&
  ok "the website's build gets its base and every address, LTR_WEBSITE_URL included" || bad "release_website_env: $got"
# shellcheck disable=SC2016 # the lines of release.sh, as written
if grep -qF 'site_args="$(release_website_env "$site_env")"' "$ROOT/scripts/release.sh" &&
  grep -qF '(cd apps/website && env $site_args pnpm run build)' "$ROOT/scripts/release.sh"; then
  ok "release.sh builds the website with release_website_env's environment"
else
  bad "release.sh does not build the website with release_website_env's environment"
fi
printf 'EXPLORER_HOST=explorer.example.net/evil\n' >"$tmp/badhost.env"
st=0
release_site_env "$tmp/badhost.env" >/dev/null 2>"$tmp/err" || st=$?
[ "$st" = 2 ] && grep -q "not a plain host name" "$tmp/err" && ok "a host name with a path is refused" || bad "bad EXPLORER_HOST: exit $st"
for v in '$(touch '"$tmp"'/ran)' 'https://docs.example.org/ ; touch x' '"https://a.example/"x' 'javascript:alert(1)'; do
  printf 'VITE_LTR_SOURCE_BASE=%s\n' "$v" >"$tmp/bad.env"
  st=0
  release_site_env "$tmp/bad.env" >/dev/null 2>"$tmp/err" || st=$?
  if [ "$st" = 2 ] && grep -q "not a plain http(s) URL" "$tmp/err" && [ ! -e "$tmp/ran" ]; then
    ok "site.env value refused, not run: $v"
  else
    bad "site.env value $v: exit $st, $(cat "$tmp/err")"
  fi
done

# No documentation site: the documentation is in the public repository, and a release builds no site of it.
if ! declare -F release_docs_dir >/dev/null && ! grep -qE 'apps/docs|docs-site|web/docs|check-links' "$ROOT/scripts/release.sh" "$ROOT/scripts/release-env.sh"; then
  ok "no documentation site is built or shipped (no web/docs)"
else
  bad "release.sh or release-env.sh still builds a documentation site"
fi

# The file list release.sh holds a build to.
mkdir -p "$tmp/conf/apps/desktop/src-tauri"
printf '{"productName": "Lataris", "version": "0.2.0"}\n' >"$tmp/conf/apps/desktop/src-tauri/tauri.conf.json"
got="$(release_artifacts "$tmp/conf" 0.1.0 x86_64-unknown-linux-gnu 1 | tr '\n' ' ')"
[ "$got" = "Lataris_0.2.0_amd64.AppImage Lataris_0.2.0_amd64.deb lataris-0.1.0-x86_64-unknown-linux-gnu.tar.gz lataris-0.1.0.cdx.json lataris-pos-0.1.0.tar.gz " ] &&
  ok "the release's file list, with the installers (named by the desktop app's version)" ||
  bad "release_artifacts: $got"
got="$(release_artifacts "$tmp/conf" 0.1.0 x86_64-unknown-linux-gnu 0 | tr '\n' ' ')"
[ "$got" = "lataris-0.1.0-x86_64-unknown-linux-gnu.tar.gz lataris-0.1.0.cdx.json lataris-pos-0.1.0.tar.gz " ] &&
  ok "without the installers" || bad "release_artifacts without desktop: $got"
# The server tarball's web/ is what contrib/deploy/provision.sh installs from.
names="$(printf '%s\n' "${RELEASE_WEB[@]%%:*}" | tr '\n' ' ')"
[ "$names" = "wallet explorer faucet website " ] && ok "web/ holds wallet, explorer, faucet and website" ||
  bad "RELEASE_WEB names: $names"
if [ -f "$ROOT/contrib/deploy/provision.sh" ]; then
  for d in web/explorer web/faucet web/website; do
    grep -q "$d" "$ROOT/contrib/deploy/provision.sh" && ok "provision.sh takes $d from the tarball" || bad "provision.sh does not mention $d"
  done
  ! grep -q 'web/docs' "$ROOT/contrib/deploy/provision.sh" && ok "provision.sh installs no documentation site" || bad "provision.sh still takes web/docs"
fi

# release_tar: the same files give the same bytes, whatever their dates, modes and the umask.
for side in 1 2; do
  t="$tmp/tar$side/lataris-x"
  mkdir -p "$t/bin" "$t/web/a"
  printf 'program\n' >"$t/bin/p" && printf 'page\n' >"$t/web/a/index.html"
  if [ "$side" = 1 ]; then
    chmod 0700 "$t/bin/p" && chmod 0600 "$t/web/a/index.html" && touch -d @1000000000 "$t/bin/p"
  else
    chmod 0775 "$t/bin/p" && chmod 0664 "$t/web/a/index.html" && chmod 0777 "$t/web"
  fi
  (umask 0077 && release_tar "$tmp/tar$side" lataris-x "$tmp/x$side.tar.gz" 1795392000)
done
if cmp -s "$tmp/x1.tar.gz" "$tmp/x2.tar.gz"; then ok "release_tar: identical bytes from differently dated and permitted copies"; else bad "release_tar: the two archives differ"; fi
listing="$(TZ=UTC tar -tzv --numeric-owner --full-time -f "$tmp/x1.tar.gz")"
if ! grep -vqE '^(d|-)rw[x-]r-[x-]r-[x-] 0/0 .* 2026-11-23 00:00:00 ' <<<"$listing" &&
  grep -qE '^-rwxr-xr-x .* lataris-x/bin/p$' <<<"$listing" && grep -qE '^-rw-r--r-- .* lataris-x/web/a/index.html$' <<<"$listing"; then
  ok "release_tar: owner 0/0, the given date, modes 0755/0644"
else
  bad "release_tar listing:"$'\n'"$listing"
fi

# release.sh refuses bad arguments before it builds anything.
expect 2 "unknown option --frobnicate" "an unknown option is refused" -- --frobnicate
expect 2 "sign needs --signer" "--sign without --signer is refused" -- --sign "$tmp/alice"
expect 2 "one commit at most" "two commits are refused" -- HEAD HEAD
expect 2 "refusing to empty" "--dist / is refused" -- --dist /
expect 2 "work needs a value" "--work without a value is refused" -- --work

# The pinned image: every download has a SHA-256 beside it, none comes from a moving tag, and every Debian
# package is named at a version.
dockerfile="$ROOT/contrib/build-image/Dockerfile"
joined="$(sed -e ':a' -e '/\\$/N; s/\\\n//; ta' "$dockerfile")"
fetches="$(grep -oE 'fetch "[^"]+" +"?[^ ;"]+"? +"[^"]+"' <<<"$joined" || true)"
nfetch="$(grep -o 'fetch "' <<<"$joined" | wc -l)"
[ "$(wc -l <<<"$fetches")" = "$nfetch" ] && ! grep -qvE '"\$\{LATARIS_[A-Z0-9_]+_SHA256\}"$' <<<"$fetches" &&
  ok "the build image checks a SHA-256 for each of its $nfetch downloads" || bad "a download in the Dockerfile has no SHA-256 check"
for v in $(grep -oE 'LATARIS_[A-Z0-9_]+_SHA256' <<<"$fetches" | sort -u); do
  grep -qE "^ *(ENV +)?$v=[0-9a-f]{64}( |\\\\|$)" "$dockerfile" || bad "$v is not a 64-digit SHA-256 in the Dockerfile"
done
if grep -qiE 'https?://[^ "]*/(continuous|latest|nightly)/' "$dockerfile"; then
  bad "the Dockerfile downloads from a moving tag: $(grep -oiE 'https?://[^ "]*/(continuous|latest|nightly)/[^ "]*' "$dockerfile" | head -1)"
else
  ok "no download from a continuous, latest or nightly tag"
fi
unpinned="$(grep -oE 'apt-get install -y --no-install-recommends [^;]*' <<<"$joined" | tr ' ' '\n' |
  grep -vE '^(apt-get|install|-y|--no-install-recommends|)$' | grep -v '=' || true)"
[ -z "$unpinned" ] && ok "every Debian package the image installs is named at a version" || bad "packages without a version: $unpinned"

# bundle-linux.sh stops at once outside the image (no SOURCE_DATE_EPOCH, no tools) rather than build.
printf 'x' >"$tmp/lataris-0.1.0-x86_64-unknown-linux-gnu.tar.gz"
st=0
env -u SOURCE_DATE_EPOCH bash "$ROOT/apps/desktop/scripts/bundle-linux.sh" --from-release "$tmp/lataris-0.1.0-x86_64-unknown-linux-gnu.tar.gz" \
  --out "$tmp/bundle-out" >"$tmp/out" 2>&1 || st=$?
[ "$st" = 1 ] && grep -q "SOURCE_DATE_EPOCH must be set" "$tmp/out" && ok "bundle-linux.sh refuses to run without SOURCE_DATE_EPOCH" ||
  bad "bundle-linux.sh without SOURCE_DATE_EPOCH: exit $st, $(cat "$tmp/out")"
st=0
SOURCE_DATE_EPOCH=1795392000 LTR_LINUXDEPLOY="" bash "$ROOT/apps/desktop/scripts/bundle-linux.sh" \
  --from-release "$tmp/lataris-0.1.0-x86_64-unknown-linux-gnu.tar.gz" --out "$tmp/bundle-out" >"$tmp/out" 2>&1 || st=$?
[ "$st" = 1 ] && grep -q "LTR_LINUXDEPLOY is not set" "$tmp/out" && ok "bundle-linux.sh refuses to run without the image's tools" ||
  bad "bundle-linux.sh without tools: exit $st, $(cat "$tmp/out")"

if [ "$fails" -gt 0 ]; then
  echo "release_test.sh: $fails FAILED" >&2
  exit 1
fi
echo "release_test.sh: all passed"
