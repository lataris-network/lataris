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
# A release key without a passphrase never signs: a copy of its file would be enough to make a release.
expect 2 "has no passphrase" "--sign refuses a key without a passphrase" -- --sign "$tmp/alice" --signer alice
ssh-keygen -q -t ed25519 -N 'a throwaway passphrase' -C throwaway-dave -f "$tmp/dave"
expect 2 "refusing to empty" "--sign goes on to the next check with a key that has one" -- --sign "$tmp/dave" --signer dave --dist /
signer_line() { echo "$1 namespaces=\"lataris-release\" $(cut -d' ' -f1,2 "$tmp/$2.pub")"; }
sign() {   # sign DIR KEY NAME [NAMESPACE]
  ssh-keygen -Y sign -q -f "$tmp/$2" -n "${4:-lataris-release}" "$1/SHA256SUMS"
  mv "$1/SHA256SUMS.sig" "$1/SHA256SUMS.$3.sig"
}
# assemble DIR: RELEASE.txt, and the macOS and Android lists when there, named in SHA256SUMS (release.sh --assemble).
assemble() { "$ROOT/scripts/release.sh" --assemble "$1" >/dev/null; }
# The UTC day of HEAD, which --assemble takes as the desktop installers' commit: latest.json's date (U-1).
head_day="$(TZ=UTC0 git -C "$ROOT" log -1 --format=%cd --date=format-local:%Y-%m-%d HEAD)"
release() {   # a fresh release directory with two files, RELEASE.txt and their SHA256SUMS
  rm -rf "$1" && mkdir -p "$1"
  printf 'pretend archive\n' >"$1/lataris-0.1.0-x86_64-unknown-linux-gnu.tar.gz"
  printf '{"bomFormat":"CycloneDX"}\n' >"$1/lataris-0.1.0.cdx.json"
  (cd "$1" && sha256sum lataris-0.1.0-x86_64-unknown-linux-gnu.tar.gz lataris-0.1.0.cdx.json >SHA256SUMS)
  assemble "$1"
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

# ---- macOS's own sums file and latest.json's signatures -----------------------------------------------------
# The macOS installers are built on GitHub's macOS runners and come with SHA256SUMS.macos, signed on its own
# (SHA256SUMS.macos.<name>.sig, namespace lataris-release). latest.json is signed for the desktop app's update
# notice (latest.json.<name>.sig, namespace lataris-update); the keys' lines allow both namespaces.
sign_file() {   # sign_file DIR FILE KEY NAME NAMESPACE
  ssh-keygen -Y sign -q -f "$tmp/$3" -n "$5" "$1/$2"
  mv "$1/$2.sig" "$1/$2.$4.sig"
}
both_ns() { echo "$1 namespaces=\"lataris-release,lataris-update\" $(cut -d' ' -f1,2 "$tmp/$2.pub")"; }
{ both_ns alice alice; both_ns bob bob; } >"$tmp/signers-both"
mac_release() {   # mac_release DIR: a release with latest.json, and the macOS files with their own sums
  release "$1"
  printf '{\n  "date": "%s",\n  "version": "0.1.0"\n}\n' "$head_day" >"$1/latest.json"
  (cd "$1" && sha256sum lataris-0.1.0-x86_64-unknown-linux-gnu.tar.gz lataris-0.1.0.cdx.json latest.json >SHA256SUMS)
  printf 'pretend dmg\n' >"$1/Lataris_0.1.0_aarch64.dmg"
  printf 'pretend app\n' >"$1/Lataris-aarch64.app.zip"
  (cd "$1" && sha256sum Lataris_0.1.0_aarch64.dmg Lataris-aarch64.app.zip >SHA256SUMS.macos)
  assemble "$1"
  for k in alice bob; do
    sign_file "$1" SHA256SUMS "$k" "$k" lataris-release
    sign_file "$1" SHA256SUMS.macos "$k" "$k" lataris-release
  done
}
mac_release "$tmp/m1"
expect 0 "OK: .*SHA256SUMS.macos.*2 distinct keys" "SHA256SUMS and SHA256SUMS.macos, each signed by two keys, pass" -- \
  --verify "$tmp/m1" --signers "$tmp/signers-both"
grep -q "NOT a valid" "$tmp/out" && bad "a SHA256SUMS.macos signature was tried against SHA256SUMS" ||
  ok "SHA256SUMS.macos.<name>.sig is checked against SHA256SUMS.macos only"
mac_release "$tmp/m2"
rm "$tmp/m2/SHA256SUMS.macos.bob.sig"
expect 1 "SHA256SUMS.macos: valid signatures from 1 distinct key" "SHA256SUMS.macos signed by one key fails" -- \
  --verify "$tmp/m2" --signers "$tmp/signers-both"
mac_release "$tmp/m3"
rm "$tmp/m3/Lataris-aarch64.app.zip"
expect 1 "do not match SHA256SUMS.macos" "a macOS file missing fails" -- --verify "$tmp/m3" --signers "$tmp/signers-both"
mac_release "$tmp/m4"
printf 'pretend\n' >"$tmp/m4/Lataris_0.1.0_x64.dmg"
expect 1 "does not name" "a macOS file neither sums file names fails" -- --verify "$tmp/m4" --signers "$tmp/signers-both"
mac_release "$tmp/m5"
sign_file "$tmp/m5" latest.json alice alice lataris-update
sign_file "$tmp/m5" latest.json bob bob lataris-update
expect 0 "latest.json: signed by 2 distinct keys" "latest.json signed by two keys for the update notice passes" -- \
  --verify "$tmp/m5" --signers "$tmp/signers-both"
mac_release "$tmp/m6"
sign_file "$tmp/m6" latest.json alice alice lataris-update
sign_file "$tmp/m6" latest.json bob bob lataris-release
expect 1 "latest.json.bob.sig: NOT a valid signature" "a latest.json signature in the release namespace does not count" -- \
  --verify "$tmp/m6" --signers "$tmp/signers-both"
expect 2 "may not be called macos" "a signer named macos is refused (its files would read as SHA256SUMS.macos's)" -- \
  --sign "$tmp/alice" --signer macos

# ---- the Android APKs' own sums file ------------------------------------------------------------------------
# release-android.yml builds the APKs and SHA256SUMS.android; each maintainer signs it on its own
# (SHA256SUMS.android.<name>.sig, namespace lataris-release), as SHA256SUMS.macos.
android_release() {   # android_release DIR: a macOS release plus the Android APKs, their sums and two signatures
  mac_release "$1"
  printf 'pretend arm64 apk\n' >"$1/lataris-0.1.0-arm64.apk"
  printf 'pretend x86_64 apk\n' >"$1/lataris-0.1.0-x86_64.apk"
  (cd "$1" && sha256sum lataris-0.1.0-arm64.apk lataris-0.1.0-x86_64.apk >SHA256SUMS.android)
  # Added after the build: SHA256SUMS names it now, and is signed again.
  assemble "$1"
  for k in alice bob; do
    sign_file "$1" SHA256SUMS "$k" "$k" lataris-release
    sign_file "$1" SHA256SUMS.android "$k" "$k" lataris-release
  done
}
android_release "$tmp/a1"
expect 0 "SHA256SUMS.android, signed by 2 distinct keys" "SHA256SUMS.android signed by two keys passes" -- \
  --verify "$tmp/a1" --signers "$tmp/signers-both"
grep -q "NOT a valid" "$tmp/out" && bad "a SHA256SUMS.android signature was tried against another sums file" ||
  ok "SHA256SUMS.android.<name>.sig is checked against SHA256SUMS.android only"
android_release "$tmp/a2"
rm "$tmp/a2/SHA256SUMS.android.bob.sig"
expect 1 "SHA256SUMS.android: valid signatures from 1 distinct key" "SHA256SUMS.android signed by one key fails" -- \
  --verify "$tmp/a2" --signers "$tmp/signers-both"
android_release "$tmp/a3"
rm "$tmp/a3/lataris-0.1.0-x86_64.apk"
expect 1 "do not match SHA256SUMS.android" "an APK missing fails" -- --verify "$tmp/a3" --signers "$tmp/signers-both"
android_release "$tmp/a4"
printf 'tampered\n' >>"$tmp/a4/lataris-0.1.0-arm64.apk"
expect 1 "do not match SHA256SUMS.android" "a tampered APK fails" -- --verify "$tmp/a4" --signers "$tmp/signers-both"
android_release "$tmp/a5"
printf 'pretend\n' >"$tmp/a5/lataris-0.1.0-armeabi.apk"
expect 1 "does not name" "an APK no sums file names fails" -- --verify "$tmp/a5" --signers "$tmp/signers-both"
mac_release "$tmp/a6"
cp "$tmp/a1/SHA256SUMS.android.alice.sig" "$tmp/a6/"
expect 1 "SHA256SUMS.android signatures without a SHA256SUMS.android" "android signatures without the sums file fail" -- \
  --verify "$tmp/a6" --signers "$tmp/signers-both"
expect 2 "may not be called android" "a signer named android is refused (its files would read as SHA256SUMS.android's)" -- \
  --sign "$tmp/alice" --signer android

# ---- SHA256SUMS names the macOS and Android lists (finding R-1) -----------------------------------------------
# The macOS and Android lists are signed on their own, so a validly signed list of an EARLIER build (older APKs)
# could be put beside a newer SHA256SUMS: SHA256SUMS names both lists with their hashes, and --verify fails when a
# list is there that SHA256SUMS does not name, or names with another hash.
android_release "$tmp/x0"
printf 'older arm64 apk\n' >"$tmp/x0/lataris-0.1.0-arm64.apk"
printf 'older x86_64 apk\n' >"$tmp/x0/lataris-0.1.0-x86_64.apk"
(cd "$tmp/x0" && sha256sum lataris-0.1.0-arm64.apk lataris-0.1.0-x86_64.apk >SHA256SUMS.android)
for k in alice bob; do sign_file "$tmp/x0" SHA256SUMS.android "$k" "$k" lataris-release; done
android_release "$tmp/x1"
cp "$tmp/x0"/lataris-0.1.0-*.apk "$tmp/x0"/SHA256SUMS.android "$tmp/x0"/SHA256SUMS.android.*.sig "$tmp/x1/"
expect 1 "SHA256SUMS.android is not the one SHA256SUMS names" "an older, validly signed Android list beside a newer SHA256SUMS fails" -- \
  --verify "$tmp/x1" --signers "$tmp/signers-both"
expect 1 "SHA256SUMS.android is not the one SHA256SUMS names" "--legacy does not let a named list differ" -- \
  --verify "$tmp/x1" --signers "$tmp/signers-both" --legacy
android_release "$tmp/x2"
grep -qE '  SHA256SUMS\.macos$' "$tmp/x2/SHA256SUMS" && grep -qE '  SHA256SUMS\.android$' "$tmp/x2/SHA256SUMS" &&
  grep -qE '  RELEASE\.txt$' "$tmp/x2/SHA256SUMS" && ok "--assemble names SHA256SUMS.macos, SHA256SUMS.android and RELEASE.txt" ||
  bad "SHA256SUMS after --assemble: $(cat "$tmp/x2/SHA256SUMS")"
expect 0 "^    patch: 3$" "--verify passes an assembled release and prints RELEASE.txt" -- \
  --verify "$tmp/x2" --signers "$tmp/signers-both"
tr '\n' ' ' <"$tmp/out" | grep -qE "version: [0-9]+\.[0-9]+\.[0-9]+ +commit: [0-9a-f]{40} +date: [0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9:]{8}Z +patch: 3" &&
  ok "RELEASE.txt holds the version, commit, date and patch number" || bad "RELEASE.txt as printed: $(cat "$tmp/out")"
# Today's published release has the lists beside SHA256SUMS, unnamed, and no RELEASE.txt: --verify fails with a
# clear message, and passes with --legacy, with a warning.
android_release "$tmp/x3"
grep -vE '  (SHA256SUMS\.macos|SHA256SUMS\.android|RELEASE\.txt)$' "$tmp/x3/SHA256SUMS" >"$tmp/x3/S" && mv "$tmp/x3/S" "$tmp/x3/SHA256SUMS"
rm "$tmp/x3/RELEASE.txt" "$tmp/x3"/SHA256SUMS.alice.sig "$tmp/x3"/SHA256SUMS.bob.sig
for k in alice bob; do sign_file "$tmp/x3" SHA256SUMS "$k" "$k" lataris-release; done
expect 1 "SHA256SUMS does not name SHA256SUMS.macos; SHA256SUMS does not name SHA256SUMS.android; there is no RELEASE.txt" \
  "a release assembled before R-1 fails, saying why" -- --verify "$tmp/x3" --signers "$tmp/signers-both"
grep -q -- "passes with --legacy" "$tmp/out" && ok "and says how it passes (--legacy)" || bad "no word of --legacy: $(cat "$tmp/out")"
expect 0 "OK: .*WARNING \(--legacy\)" "a release assembled before R-1 passes with --legacy, with a warning" -- \
  --verify "$tmp/x3" --signers "$tmp/signers-both" --legacy
# A list SHA256SUMS names must be there.
android_release "$tmp/x4"
rm "$tmp/x4/SHA256SUMS.android" "$tmp/x4"/SHA256SUMS.android.*.sig "$tmp/x4"/lataris-0.1.0-*.apk
expect 1 "names SHA256SUMS.android, which is not there" "a named list that is missing fails" -- --verify "$tmp/x4" --signers "$tmp/signers-both"
# Assembling again: the patch number goes up, the signatures of SHA256SUMS go (it must be signed again), the lists'
# own signatures stay; a published RELEASE.txt given with --previous counts on from its number.
"$ROOT/scripts/release.sh" --assemble "$tmp/x2" >"$tmp/out" 2>&1
grep -q "patch: 4" "$tmp/x2/RELEASE.txt" && grep -q "removed SHA256SUMS.alice.sig" "$tmp/out" && [ ! -e "$tmp/x2/SHA256SUMS.bob.sig" ] &&
  [ -e "$tmp/x2/SHA256SUMS.android.bob.sig" ] && [ -e "$tmp/x2/SHA256SUMS.macos.alice.sig" ] &&
  ok "--assemble again: patch 4, the signatures of SHA256SUMS removed, the lists' own kept" || bad "--assemble again: $(cat "$tmp/out")"
expect 1 "from 0 distinct key" "a release assembled again and not signed again fails" -- --verify "$tmp/x2" --signers "$tmp/signers-both"
# With --previous every file comes from COMMIT, so its latarisd must say the number that the release gets.
node_patch="$(git -C "$ROOT" show HEAD:bins/latarisd/src/main.rs | sed -n 's/^const PATCH: u32 = \([0-9]*\);$/\1/p')"
[ -n "$node_patch" ] && ok "latarisd has a patch number" || bad "no PATCH in bins/latarisd/src/main.rs"
published() { sed "s/^patch: .*/patch: $1/" "$tmp/x2/RELEASE.txt" >"$tmp/published-release.txt"; }
release "$tmp/x5"
published "$node_patch"
expect 1 "latarisd of .* says patch $node_patch, but this release is patch $((node_patch + 1))" \
  "a release whose node says another patch number is refused" -- --assemble "$tmp/x5" --previous "$tmp/published-release.txt"
published "$((node_patch - 1))"
"$ROOT/scripts/release.sh" --assemble "$tmp/x5" --previous "$tmp/published-release.txt" >/dev/null
grep -q "patch: $node_patch$" "$tmp/x5/RELEASE.txt" && ok "--previous counts on from the published patch number" || bad "--previous: $(cat "$tmp/x5/RELEASE.txt")"

# ---- latest.json's date and the desktop installers' commit (U-1) ----------------------------------------------
# The desktop app announces a later date of its own version as a corrected build: latest.json's date must be the
# UTC day of the commit every desktop installer of the directory is built from (RELEASE.txt's desktop).
# An older commit of the same tree, made here: a shallow clone (CI's) holds no other day's. Nothing refers to it.
older_time="$(($(git -C "$ROOT" log -1 --format=%ct) - 3 * 86400)) +0000"
older="$(GIT_AUTHOR_NAME=test GIT_AUTHOR_EMAIL=test@example.invalid GIT_AUTHOR_DATE="$older_time" GIT_COMMITTER_NAME=test \
  GIT_COMMITTER_EMAIL=test@example.invalid GIT_COMMITTER_DATE="$older_time" git -C "$ROOT" commit-tree 'HEAD^{tree}' -m older)"
older_day="$(TZ=UTC0 git -C "$ROOT" log -1 --format=%cd --date=format-local:%Y-%m-%d "$older")"
android_release "$tmp/y1"
grep -q "^desktop: $(git -C "$ROOT" rev-parse HEAD)$" "$tmp/y1/RELEASE.txt" && grep -q "^desktop-date: $head_day$" "$tmp/y1/RELEASE.txt" &&
  ok "RELEASE.txt names the desktop installers' commit and its day" || bad "RELEASE.txt: $(cat "$tmp/y1/RELEASE.txt")"
# Assembled at an older commit, the desktop installers are of that commit: a latest.json of a later day is refused.
rm -rf "$tmp/y2" && mkdir -p "$tmp/y2"
printf 'pretend archive\n' >"$tmp/y2/lataris-0.1.0-x86_64-unknown-linux-gnu.tar.gz"
printf '{\n  "date": "%s",\n  "version": "0.1.0"\n}\n' "$head_day" >"$tmp/y2/latest.json"
(cd "$tmp/y2" && sha256sum lataris-0.1.0-x86_64-unknown-linux-gnu.tar.gz latest.json >SHA256SUMS)
expect 1 "latest.json's date is $head_day, but the desktop installers here are of .*$older_day" \
  "a latest.json of a later day than the desktop installers' commit is refused" -- --assemble "$tmp/y2" "$older"
# --desktop: every desktop installer must be there.
expect 1 "lacks the Linux .deb, the AppImage, the Windows installer, the macOS installers" \
  "--desktop without the installers of every platform is refused" -- --assemble "$tmp/x5" --desktop "$older"
# The installers of every platform rebuilt from HEAD, with latest.json of that day: taken.
release "$tmp/y3"
printf '{\n  "date": "%s",\n  "version": "0.1.0"\n}\n' "$older_day" >"$tmp/y3/latest.json"
for f in Lataris_0.1.0_amd64.deb Lataris_0.1.0_amd64.AppImage Lataris_0.1.0_x64-setup.exe Lataris_0.1.0_aarch64.dmg; do printf 'pretend %s\n' "$f" >"$tmp/y3/$f"; done
(cd "$tmp/y3" && sha256sum Lataris_0.1.0_aarch64.dmg >SHA256SUMS.macos && sha256sum latest.json Lataris_0.1.0_amd64.deb Lataris_0.1.0_amd64.AppImage Lataris_0.1.0_x64-setup.exe >>SHA256SUMS)
expect 1 "latest.json's date is $older_day" "an older latest.json beside installers of a later commit is refused too" -- --assemble "$tmp/y3" --desktop HEAD
printf '{\n  "date": "%s",\n  "version": "0.1.0"\n}\n' "$head_day" >"$tmp/y3/latest.json"
expect 0 "desktop-date: $head_day" "installers of every platform from one commit, with latest.json of its day, are taken" -- --assemble "$tmp/y3" --desktop HEAD
# --verify holds latest.json to RELEASE.txt's desktop-date.
android_release "$tmp/y4"
printf '{\n  "date": "%s",\n  "version": "0.1.0"\n}\n' "$older_day" >"$tmp/y4/latest.json"
(cd "$tmp/y4" && grep -v '  latest.json$' SHA256SUMS >S && sha256sum latest.json >>S && mv S SHA256SUMS)
for k in alice bob; do rm -f "$tmp/y4/SHA256SUMS.$k.sig"; sign_file "$tmp/y4" SHA256SUMS "$k" "$k" lataris-release; done
expect 1 "latest.json's date is $older_day, but RELEASE.txt says the desktop installers are of a commit of $head_day" \
  "--verify refuses a latest.json whose date is not the desktop installers' day" -- --verify "$tmp/y4" --signers "$tmp/signers-both"

# ---- scripts/publish_release.sh: a draft GitHub Release, dry run unless --create ---------------------------
# A fake gh records its arguments; `release view` answers "not found" unless GH_FAKE_EXISTS is set.
mkdir -p "$tmp/fakebin"
cat >"$tmp/fakebin/gh" <<'EOF'
#!/bin/sh
printf '%s\n' "$*" >>"$GH_FAKE_LOG"
case "$1 $2" in
  "release view") [ -n "${GH_FAKE_EXISTS:-}" ] && exit 0; echo "release not found" >&2; exit 1 ;;
  "auth status") exit 0 ;;
esac
exit 0
EOF
chmod 0755 "$tmp/fakebin/gh"
publish() {   # publish WANT PATTERN DESCRIPTION -- ARGS…: run publish_release.sh with the fake gh
  local want="$1" pattern="$2" what="$3" st=0
  shift 4
  : >"$tmp/gh.log"
  PATH="$tmp/fakebin:$PATH" GH_FAKE_LOG="$tmp/gh.log" "$ROOT/scripts/publish_release.sh" "$@" >"$tmp/out" 2>&1 || st=$?
  if [ "$st" = "$want" ] && grep -qE "$pattern" "$tmp/out"; then ok "$what"; else bad "$what: exit $st (wanted $want), output:"; sed 's/^/     /' "$tmp/out" >&2; fi
}
android_release "$tmp/p1"
printf '# Lataris 0.1.0\n' >"$tmp/notes.md"
publish 0 "dry run" "publish_release.sh: a dry run by default" -- --dist "$tmp/p1" --notes "$tmp/notes.md" --signers "$tmp/signers-both" 0.1.0
[ ! -s "$tmp/gh.log" ] && ok "a dry run never calls gh" || bad "a dry run called gh: $(cat "$tmp/gh.log")"
grep -q "Lataris_0.1.0_aarch64.dmg" "$tmp/out" && grep -q "SHA256SUMS.macos.alice.sig" "$tmp/out" &&
  grep -q "lataris-0.1.0-arm64.apk" "$tmp/out" && grep -q "SHA256SUMS.android.bob.sig" "$tmp/out" &&
  ok "the dry run lists every file, the macOS and Android files and the signatures included" || bad "the dry run's file list: $(cat "$tmp/out")"
publish 0 "draft" "publish_release.sh --create makes a draft" -- --create --dist "$tmp/p1" --notes "$tmp/notes.md" --signers "$tmp/signers-both" 0.1.0
create="$(grep '^release create' "$tmp/gh.log" || true)"
case "$create" in
  "release create v0.1.0 --repo lataris-network/lataris --draft --verify-tag --title Lataris 0.1.0 --notes-file $tmp/notes.md "*)
    ok "gh release create: tag v0.1.0, lataris-network/lataris, draft, the tag must exist, the notes file" ;;
  *) bad "gh release create arguments: $create" ;;
esac
for f in SHA256SUMS SHA256SUMS.alice.sig SHA256SUMS.macos SHA256SUMS.macos.bob.sig latest.json Lataris-aarch64.app.zip \
  SHA256SUMS.android SHA256SUMS.android.alice.sig SHA256SUMS.android.bob.sig lataris-0.1.0-arm64.apk lataris-0.1.0-x86_64.apk; do
  grep -q "$tmp/p1/$f" <<<"$create" || bad "gh release create does not upload $f"
done
grep -q '^release view v0.1.0 --repo lataris-network/lataris' "$tmp/gh.log" &&
  ok "--create first checks that no release of the tag exists" || bad "no release view before create: $(cat "$tmp/gh.log")"
GH_FAKE_EXISTS=1 publish 1 "already" "--create stops when the tag has a release already" -- --create --dist "$tmp/p1" --notes "$tmp/notes.md" --signers "$tmp/signers-both" 0.1.0
grep -q '^release create' "$tmp/gh.log" && bad "gh release create ran although the release exists" || ok "nothing is created over an existing release"
android_release "$tmp/p2"
printf 'tampered\n' >>"$tmp/p2/lataris-0.1.0.cdx.json"
publish 1 "do not match SHA256SUMS" "files that do not match SHA256SUMS stop it" -- --create --dist "$tmp/p2" --notes "$tmp/notes.md" 0.1.0
[ ! -s "$tmp/gh.log" ] && ok "a mismatched release never reaches gh" || bad "gh called for a mismatched release"
android_release "$tmp/p3"
printf 'x\n' >"$tmp/p3/install.sh"
publish 1 "does not name" "a file no sums file names stops it" -- --dist "$tmp/p3" --notes "$tmp/notes.md" 0.1.0
android_release "$tmp/p4"
rm "$tmp/p4"/*.sig
publish 1 "NOT verified" "a release without valid signatures stops a dry run" -- --dist "$tmp/p4" --notes "$tmp/notes.md" --signers "$tmp/signers-both" 0.1.0
publish 1 "NOT verified" "a release without valid signatures stops --create" -- --create --dist "$tmp/p4" --notes "$tmp/notes.md" --signers "$tmp/signers-both" 0.1.0
[ ! -s "$tmp/gh.log" ] && ok "an unsigned release never reaches gh" || bad "gh called for an unsigned release: $(cat "$tmp/gh.log")"
android_release "$tmp/p5"
rm "$tmp/p5/SHA256SUMS.bob.sig"
publish 1 "NOT verified" "a release signed by one key stops --create" -- --create --dist "$tmp/p5" --notes "$tmp/notes.md" --signers "$tmp/signers-both" 0.1.0
[ ! -s "$tmp/gh.log" ] && ok "a release signed by one key never reaches gh" || bad "gh called for a release signed once"
# No Android files at all (the Android release key does not exist yet): a draft with a note, like one without macOS files.
mac_release "$tmp/p6"
publish 0 "note: no SHA256SUMS.android" "a release without Android files is a draft, with a note" -- --create --dist "$tmp/p6" --notes "$tmp/notes.md" --signers "$tmp/signers-both" 0.1.0
create="$(grep '^release create' "$tmp/gh.log" || true)"
if grep -q "$tmp/p6/SHA256SUMS.macos " <<<"$create" && ! grep -qE '\.apk|SHA256SUMS\.android' <<<"$create"; then
  ok "the draft of a release without Android files uploads the rest and no Android file"
else
  bad "gh release create for a release without Android files: $create"
fi
# Never half an Android release: an APK, or a sums file, without the other.
mac_release "$tmp/p6a"
printf 'pretend arm64 apk\n' >"$tmp/p6a/lataris-0.1.0-arm64.apk"
publish 1 "does not name" "an APK without SHA256SUMS.android stops it" -- --create --dist "$tmp/p6a" --notes "$tmp/notes.md" --signers "$tmp/signers-both" 0.1.0
[ ! -s "$tmp/gh.log" ] && ok "an APK no sums file names never reaches gh" || bad "gh called for an APK without SHA256SUMS.android"
android_release "$tmp/p7"
rm "$tmp/p7/SHA256SUMS.android.bob.sig"
publish 1 "SHA256SUMS.android: valid signatures from 1 distinct key" "SHA256SUMS.android signed by one key stops --create" -- --create --dist "$tmp/p7" --notes "$tmp/notes.md" --signers "$tmp/signers-both" 0.1.0
[ ! -s "$tmp/gh.log" ] && ok "an Android sums file signed once never reaches gh" || bad "gh called for SHA256SUMS.android signed once"
android_release "$tmp/p8"
rm "$tmp/p8/lataris-0.1.0-x86_64.apk"
publish 1 "no lataris-0.1.0-x86_64.apk" "a release without one of the two APKs stops it" -- --dist "$tmp/p8" --notes "$tmp/notes.md" --signers "$tmp/signers-both" 0.1.0
publish 1 "no release notes" "missing release notes stop it" -- --dist "$tmp/p1" 9.9.9
publish 1 "not a release of 0.2.0" "a directory of another version stops it" -- --dist "$tmp/p1" --notes "$tmp/notes.md" 0.2.0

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
assemble "$full"
sign "$full" alice alice
sign "$full" bob bob
expect 0 "OK: .*2 distinct keys" "a release with the installers and the point of sale verifies" -- \
  --verify "$full" --signers "$tmp/signers"

# --verify and the Windows pair: an installer with no miner zip is a release of 0.1.0's shape and verifies; a miner
# zip with no installer fails; an installer and a zip go through the pair check (here with a fake 7z).
winrel() {   # winrel DIR FILE...: a signed release of those files
  rm -rf "$1" && mkdir -p "$1"
  shift_dir="$1"; shift
  for f in "$@"; do printf 'pretend %s\n' "$f" >"$shift_dir/$f"; done
  (cd "$shift_dir" && find . -maxdepth 1 -type f ! -name SHA256SUMS -printf '%P\n' | LC_ALL=C sort | xargs -d '\n' sha256sum >SHA256SUMS)
  assemble "$shift_dir"
  sign "$shift_dir" alice alice
  sign "$shift_dir" bob bob
}
winrel "$tmp/w1" lataris-0.1.0-x86_64-unknown-linux-gnu.tar.gz Lataris_0.1.0_x64-setup.exe
expect 0 "OK: .*2 distinct keys" "installer only: a release with the Windows installer and no miner zip verifies" -- \
  --verify "$tmp/w1" --signers "$tmp/signers"
winrel "$tmp/w2" lataris-0.1.0-x86_64-unknown-linux-gnu.tar.gz lataris-miner-0.1.0-x86_64-pc-windows-gnu.zip
expect 1 "go together: found 0 installer.s. and 1 miner zip" "zip only: a miner zip without its installer fails" -- \
  --verify "$tmp/w2" --signers "$tmp/signers"
winrel "$tmp/w3" lataris-0.1.0-x86_64-unknown-linux-gnu.tar.gz Lataris_0.1.0_x64-setup.exe Lataris_0.2.0_x64-setup.exe
expect 1 "go together: found 2 installer.s. and 0 miner zip" "two installers fail" -- \
  --verify "$tmp/w3" --signers "$tmp/signers"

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
got="$(release_artifacts "$tmp/conf" 0.1.0 x86_64-unknown-linux-gnu 1 1 | tr '\n' ' ')"
[ "$got" = "Lataris_0.2.0_amd64.AppImage Lataris_0.2.0_amd64.deb Lataris_0.2.0_x64-setup.exe lataris-0.1.0-x86_64-pc-windows-gnu.zip lataris-0.1.0-x86_64-unknown-linux-gnu.tar.gz lataris-0.1.0.cdx.json lataris-miner-0.1.0-x86_64-pc-windows-gnu.zip lataris-pos-0.1.0.tar.gz latest.json " ] &&
  ok "the release's file list: Linux and Windows, with the installers (named by the desktop app's version)" ||
  bad "release_artifacts: $got"
got="$(release_artifacts "$tmp/conf" 0.1.0 x86_64-unknown-linux-gnu 1 0 | tr '\n' ' ')"
[ "$got" = "Lataris_0.2.0_amd64.AppImage Lataris_0.2.0_amd64.deb lataris-0.1.0-x86_64-unknown-linux-gnu.tar.gz lataris-0.1.0.cdx.json lataris-pos-0.1.0.tar.gz latest.json " ] &&
  ok "Linux only, with its installers" || bad "release_artifacts without Windows: $got"
got="$(release_artifacts "$tmp/conf" 0.1.0 x86_64-unknown-linux-gnu 0 1 | tr '\n' ' ')"
[ "$got" = "lataris-0.1.0-x86_64-pc-windows-gnu.zip lataris-0.1.0-x86_64-unknown-linux-gnu.tar.gz lataris-0.1.0.cdx.json lataris-miner-0.1.0-x86_64-pc-windows-gnu.zip lataris-pos-0.1.0.tar.gz latest.json " ] &&
  ok "without the installers: the Windows zip and the miner's zip stay" || bad "release_artifacts without desktop: $got"
got="$(release_artifacts "$tmp/conf" 0.1.0 x86_64-unknown-linux-gnu 0 0 | tr '\n' ' ')"
[ "$got" = "lataris-0.1.0-x86_64-unknown-linux-gnu.tar.gz lataris-0.1.0.cdx.json lataris-pos-0.1.0.tar.gz latest.json " ] &&
  ok "a build on this machine: Linux programs, point of sale, SBOM, latest.json" || bad "release_artifacts local: $got"
# The server tarball's web/ is what contrib/deploy/provision.sh installs from.
names="$(printf '%s\n' "${RELEASE_WEB[@]%%:*}" | tr '\n' ' ')"
[ "$names" = "walletd explorer faucet website " ] && ok "web/ holds walletd (ltr-walletd's pages), explorer, faucet and website" ||
  bad "RELEASE_WEB names: $names"
# web/wallet is the web wallet's browser build (wallet.<domain>; provision.sh links it as /srv/lataris/wallet):
# apps/wallet-web built with VITE_WALLET_BACKEND=browser into dist-browser/. A tree whose wallet-web knows that
# variable must give it; one that does not yet is released without web/wallet, and the build says so.
mkdir -p "$tmp/bw/apps/wallet-web/src"
printf 'export const x = 1;\n' >"$tmp/bw/apps/wallet-web/src/main.ts"
release_browser_wallet_wanted "$tmp/bw" && bad "a wallet-web without VITE_WALLET_BACKEND asks for a browser build" ||
  ok "a wallet-web that does not know VITE_WALLET_BACKEND yet: no browser build asked for"
printf 'const backend = import.meta.env.VITE_WALLET_BACKEND;\n' >"$tmp/bw/apps/wallet-web/src/backend.ts"
release_browser_wallet_wanted "$tmp/bw" && ok "a wallet-web that knows VITE_WALLET_BACKEND must give its browser build" ||
  bad "release_browser_wallet_wanted misses VITE_WALLET_BACKEND in src/"
[ "$(printf '%s ' "${RELEASE_BROWSER_WALLETS[@]:-}")" = "wallet:main:apps/wallet-web/dist-browser-main wallet-testnet:testnet:apps/wallet-web/dist-browser " ] &&
  ok "web/wallet is main's browser build (dist-browser-main), web/wallet-testnet the testnet's (dist-browser)" ||
  bad "RELEASE_BROWSER_WALLETS: ${RELEASE_BROWSER_WALLETS[*]:-}"
grep -qF "VITE_WALLET_BACKEND=browser VITE_WALLET_NETWORK='\$wnet' LTR_WALLET_WASM_DIR=" "$ROOT/scripts/release.sh" &&
  grep -qF "the web wallet's browser build is missing" "$ROOT/scripts/release.sh" &&
  grep -qF "is released without web/" "$ROOT/scripts/release.sh" &&
  ok "release.sh builds the browser wallet, fails when it is missing, and warns while wallet-web has none" ||
  bad "release.sh does not build web/wallet as it should"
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

# latest.json: the version and the commit's date, nothing else, unless contrib/release-signers-next names the
# next keys (rotation), each as its name and key.
mkdir -p "$tmp/lj/contrib"
got="$(release_latest_json "$tmp/lj" 1795392000 0.2.0)"
[ "$got" = "$(printf '{\n  "date": "2026-11-23",\n  "version": "0.2.0"\n}')" ] &&
  ok "latest.json holds the version and the date only" || bad "release_latest_json: $got"
# The date is the commit time's UTC day, whatever the time of day: the desktop app compares it with the UTC day of
# the commit time it was built with (SOURCE_DATE_EPOCH), so the build it announces never announces itself.
got="$(release_latest_json "$tmp/lj" $((1795392000 + 86399)) 0.2.0)"
grep -q '"date": "2026-11-23"' <<<"$got" && ok "latest.json's date is the commit time's UTC day (23:59:59 is still that day)" ||
  bad "release_latest_json late in the day: $got"
{ echo "# the next keys"; echo "carol namespaces=\"lataris-release,lataris-update\" $(cut -d' ' -f1,2 "$tmp/carol.pub")"; } \
  >"$tmp/lj/contrib/release-signers-next"
got="$(release_latest_json "$tmp/lj" 1795392000 0.2.0)"
want="$(python3 -I -c 'import json, sys
print(json.dumps({"date": "2026-11-23", "signers_next": [{"key": sys.argv[1], "name": "carol"}], "version": "0.2.0"}, indent=2, sort_keys=True))' \
  "$(cut -d' ' -f1,2 "$tmp/carol.pub")")"
[ "$got" = "$want" ] && ok "latest.json names the next signers from contrib/release-signers-next" || bad "release_latest_json with next: $got"
printf 'bad/name ssh-ed25519 AAAA\n' >"$tmp/lj/contrib/release-signers-next"
st=0
release_latest_json "$tmp/lj" 1795392000 0.2.0 >/dev/null 2>"$tmp/err" || st=$?
[ "$st" != 0 ] && grep -q "bad/name" "$tmp/err" && ok "a next signer's name with other characters is refused" || bad "bad next signer: exit $st"
grep -q 'latest.json' <<<"$(release_artifacts "$tmp/conf" 0.1.0 x86_64-unknown-linux-gnu 0 0)" &&
  ok "latest.json is a release file (in SHA256SUMS)" || bad "latest.json is not in the release's file list"

# ---- the Windows release (release-env.sh; nothing is built) ----------------------------------------------
# The program zip ships the node and the wallet, never the miner.
[ "${RELEASE_WINDOWS_TRIPLE:-}" = x86_64-pc-windows-gnu ] && ok "the Windows target is x86_64-pc-windows-gnu" ||
  bad "RELEASE_WINDOWS_TRIPLE is '${RELEASE_WINDOWS_TRIPLE:-}'"
[ "$(printf '%s ' "${RELEASE_WINDOWS_BINS[@]:-}")" = "latarisd lataris-cli ltr-walletd ltr-wallet-cli " ] &&
  ok "the Windows zip holds latarisd, lataris-cli, ltr-walletd and ltr-wallet-cli" ||
  bad "RELEASE_WINDOWS_BINS: ${RELEASE_WINDOWS_BINS[*]:-}"
# shellcheck disable=SC2076 # a literal match
[[ " ${RELEASE_WINDOWS_BINS[*]:-} " =~ " ltr-miner " ]] && bad "the miner is in the Windows zip" || ok "the miner is not in the Windows zip"
[ "${RELEASE_WINDOWS_MINER_BIN:-}" = ltr-miner ] && ok "the miner is built with the Windows programs, for a zip of its own" ||
  bad "RELEASE_WINDOWS_MINER_BIN is '${RELEASE_WINDOWS_MINER_BIN:-}'"
grep -qF -- '"$RELEASE_WINDOWS_MINER_BIN"; do bins+=(--bin' "$ROOT/scripts/release-env.sh" &&
  ok "release_build_windows builds the miner in the same cargo run" || bad "release_build_windows does not build the miner"
# shellcheck disable=SC2016 # the line of release-env.sh, as written
grep -qF -- '-C link-arg=-Wl,--no-insert-timestamp' "$ROOT/scripts/release-env.sh" &&
  ok "Windows programs are linked without a time stamp (--no-insert-timestamp)" || bad "no --no-insert-timestamp in release-env.sh"

# The import libraries of raw-dylib crates come from release-dlltool.sh (rustc's -C dlltool), named after the
# package and cargo's unit hash rather than rustc's random directory; any other call passes through as it is.
# shellcheck disable=SC2016 # the lines of the scripts, as written
grep -qF -- '-C dlltool=$src/scripts/release-dlltool.sh' "$ROOT/scripts/release-env.sh" &&
  grep -qF -- '-C dlltool=$repo/scripts/release-dlltool.sh' "$ROOT/apps/desktop/scripts/bundle-windows.sh" &&
  ok "the Windows programs and the desktop app get their import libraries from release-dlltool.sh (-C dlltool)" ||
  bad "release-env.sh or bundle-windows.sh does not pass -C dlltool=…/release-dlltool.sh"
mkdir -p "$tmp/dbin"
cat >"$tmp/dbin/x86_64-w64-mingw32-dlltool" <<'EOF'
#!/bin/sh
# Records its arguments and writes the -l file, as dlltool would.
printf ' %s \n' "$*" >>"$DLLTOOL_LOG"
while [ $# -gt 1 ]; do
  if [ "$1" = -l ]; then printf 'archive\n' >"$2"; fi
  shift
done
EOF
chmod 0755 "$tmp/dbin/x86_64-w64-mingw32-dlltool"
dlltool_as_rustc() {   # dlltool_as_rustc DIR: release-dlltool.sh run in DIR with rustc's arguments; prints its stderr
  : >"$tmp/dlltool.log"
  (cd "$1" && PATH="$tmp/dbin:$PATH" DLLTOOL_LOG="$tmp/dlltool.log" "$ROOT/scripts/release-dlltool.sh" \
    -d "$1/kernel32.dll_imports.def" -D kernel32.dll -l "$1/kernel32.dll_imports.lib" -m i386:x86-64 -f --64 \
    --no-leading-underscore --temp-prefix kernel32.dll) 2>&1
}
d="$tmp/dt/x86_64-pc-windows-gnu/release/build/windows-sys/4a1df02ee4ca96e4/out/rustcAb12Cd"
mkdir -p "$d"
err="$(dlltool_as_rustc "$d")"
[ -z "$err" ] && [ -f "$d/kernel32.dll_imports.lib" ] && [ ! -e "$d/windows-sys-4a1df02ee4ca96e4-kernel32.dll_imports.lib" ] &&
  grep -qF -- ' -l windows-sys-4a1df02ee4ca96e4-kernel32.dll_imports.lib ' "$tmp/dlltool.log" &&
  ok "release-dlltool.sh: the import library is named <package>-<unit hash>-<DLL>, and lands where rustc wants it" ||
  bad "release-dlltool.sh: stderr '$err', dlltool ran with: $(cat "$tmp/dlltool.log")"
d="$tmp/dt/release/deps/rustcAb12Cd"
mkdir -p "$d"
err="$(dlltool_as_rustc "$d")"
[ -z "$err" ] && [ -f "$d/kernel32.dll_imports.lib" ] && grep -qF -- " -l $d/kernel32.dll_imports.lib " "$tmp/dlltool.log" &&
  ok "release-dlltool.sh: outside cargo's directory of one unit, dlltool runs unchanged" ||
  bad "release-dlltool.sh, any other call: stderr '$err', dlltool ran with: $(cat "$tmp/dlltool.log")"
# The Windows files are built from RELEASE_WINDOWS_DIR, where release.sh --in-image mounts the work directory too.
# shellcheck disable=SC2016 # the line of release.sh, as written
[ "${RELEASE_WINDOWS_DIR:-}" = /lataris-windows ] &&
  grep -qF -- '-v "$work:$RELEASE_WINDOWS_DIR" -v "$cache:$RELEASE_WINDOWS_DIR/cache"' "$ROOT/scripts/release.sh" &&
  ok "the Windows files are built from /lataris-windows, a second mount of the work directory and the cache" ||
  bad "RELEASE_WINDOWS_DIR is '${RELEASE_WINDOWS_DIR:-}', or release.sh does not mount the work directory there"

# The installer's settings: NSIS only (no MSI), per user, English, the repo's template, the WebView2
# bootstrapper downloaded when WebView2 is missing; the template stores no file dates and installs to
# %LOCALAPPDATA%\Programs.
wconf="$(python3 -I -c 'import json, sys
c = json.load(open(sys.argv[1]))["bundle"]
w = c["windows"]; n = w["nsis"]
print(c["targets"], n["installMode"], n["template"], n["languages"], w["webviewInstallMode"]["type"], "wix" in w)' \
  "$ROOT/apps/desktop/src-tauri/tauri.windows.conf.json")"
[ "$wconf" = "['nsis'] currentUser windows/installer.nsi ['English'] downloadBootstrapper False" ] &&
  ok "tauri.windows.conf.json: NSIS only, per user, the repo's template, English, the WebView2 bootstrapper" ||
  bad "tauri.windows.conf.json: $wconf"
nsi="$ROOT/apps/desktop/src-tauri/windows/installer.nsi"
grep -qx 'SetDateSave off' "$nsi" && grep -qF 'StrCpy $INSTDIR "$LOCALAPPDATA\Programs\${PRODUCTNAME}"' "$nsi" &&
  grep -qF '!include "{{tauri_dir}}/windows/RestartManager.nsh"' "$nsi" && ! grep -q 'Win\\RestartManager.nsh"' "$nsi" &&
  ! grep -qF '{{#each resources_dirs}}' "$nsi" &&
  ok "installer.nsi: no file dates, %LOCALAPPDATA%\\Programs, the Restart Manager macros from this repository, folders in sorted order" ||
  bad "installer.nsi lacks one of its four changes"

# release_zip: the same files give the same bytes, whatever their dates, modes and the umask.
for side in 1 2; do
  t="$tmp/zip$side/lataris-w"
  mkdir -p "$t/bin" "$t/web/a"
  printf 'program\n' >"$t/bin/p.exe" && printf 'page\n' >"$t/web/a/index.html"
  if [ "$side" = 1 ]; then
    chmod 0700 "$t/bin/p.exe" && chmod 0600 "$t/web/a/index.html" && touch -d @1000000000 "$t/bin/p.exe"
  else
    chmod 0775 "$t/bin/p.exe" && chmod 0664 "$t/web/a/index.html" && chmod 0777 "$t/web"
  fi
  (umask 0077 && release_zip "$tmp/zip$side" lataris-w "$tmp/w$side.zip" 1795392000)
done
if [ -s "$tmp/w1.zip" ] && cmp -s "$tmp/w1.zip" "$tmp/w2.zip"; then
  ok "release_zip: identical bytes from differently dated and permitted copies"
else
  bad "release_zip: the two archives differ or are missing"
fi
zlisting="$(python3 -I - "$tmp/w1.zip" <<'EOF' 2>&1
import sys, zipfile
for i in zipfile.ZipFile(sys.argv[1]).infolist():
    print(i.filename, "%04d-%02d-%02d %02d:%02d:%02d" % i.date_time, oct(i.external_attr >> 16), i.compress_type, i.create_system, len(i.extra))
EOF
)"
want_listing="lataris-w/ 2026-11-23 00:00:00 0o40755 0 3 0
lataris-w/bin/ 2026-11-23 00:00:00 0o40755 0 3 0
lataris-w/bin/p.exe 2026-11-23 00:00:00 0o100755 8 3 0
lataris-w/web/ 2026-11-23 00:00:00 0o40755 0 3 0
lataris-w/web/a/ 2026-11-23 00:00:00 0o40755 0 3 0
lataris-w/web/a/index.html 2026-11-23 00:00:00 0o100644 8 3 0"
[ "$zlisting" = "$want_listing" ] && ok "release_zip: names sorted, every date the epoch, modes 0755/0644, deflate, no extra fields" ||
  bad "release_zip listing:"$'\n'"$zlisting"

# release_pe_check: only system DLLs (and WebView2Loader.dll where allowed) and no link time stamp.
mkpe() {   # mkpe FILE TIMESTAMP: the headers of a PE file, as far as the check reads them
  python3 -I -c 'import struct, sys
head = bytearray(0x40); head[0:2] = b"MZ"; struct.pack_into("<I", head, 0x3c, 0x40)
open(sys.argv[1], "wb").write(bytes(head) + b"PE\0\0" + struct.pack("<HHI", 0x8664, 3, int(sys.argv[2])) + bytes(64))' "$1" "$2"
}
cat >"$tmp/fake-objdump" <<'EOF'
#!/bin/sh
# Prints the import tables written beside the file (FILE.imports), as `objdump -p` would.
[ "$1" = -p ] || exit 2
echo "$2:     file format pei-x86-64"
echo "The Import Tables (interpreted .idata section contents)"
while read -r dll; do printf '\tDLL Name: %s\n' "$dll"; done <"$2.imports"
EOF
chmod 0755 "$tmp/fake-objdump"
mkpe "$tmp/good.exe" 0 && printf 'KERNEL32.dll\nntdll.dll\nbcryptprimitives.dll\napi-ms-win-core-synch-l1-2-0.dll\nWS2_32.dll\n' >"$tmp/good.exe.imports"
mkpe "$tmp/app.exe" 0 && printf 'KERNEL32.dll\nWebView2Loader.dll\nUSER32.dll\n' >"$tmp/app.exe.imports"
mkpe "$tmp/gcc.exe" 0 && printf 'KERNEL32.dll\nlibgcc_s_seh-1.dll\nlibwinpthread-1.dll\n' >"$tmp/gcc.exe.imports"
mkpe "$tmp/stamped.exe" 1795392000 && printf 'KERNEL32.dll\n' >"$tmp/stamped.exe.imports"
pe() {   # pe WANT_STATUS PATTERN DESCRIPTION -- ARGS…
  local want="$1" pattern="$2" what="$3" st=0
  shift 4
  release_pe_check "$tmp/fake-objdump" "$@" >"$tmp/out" 2>&1 || st=$?
  if [ "$st" = "$want" ] && grep -qE "$pattern" "$tmp/out"; then ok "$what"; else bad "$what: exit $st, $(cat "$tmp/out")"; fi
}
pe 0 "good.exe: KERNEL32.dll" "release_pe_check: system DLLs and API sets pass" -- "" "$tmp/good.exe"
pe 1 "libgcc_s_seh-1.dll.*libwinpthread-1.dll|libwinpthread-1.dll.*libgcc_s_seh-1.dll" "release_pe_check: MinGW runtime DLLs fail, named" -- "" "$tmp/gcc.exe"
pe 1 "app.exe: imports WebView2Loader.dll" "release_pe_check: WebView2Loader.dll fails where it is not allowed" -- "" "$tmp/app.exe"
pe 0 "app.exe" "release_pe_check: WebView2Loader.dll passes for the app" -- WebView2Loader.dll "$tmp/app.exe"
pe 1 "stamped.exe: link time stamp" "release_pe_check: a link time stamp fails" -- "" "$tmp/stamped.exe"
pe 1 "gcc.exe" "release_pe_check: one bad file among good ones fails" -- "" "$tmp/good.exe" "$tmp/gcc.exe"

# release_windows_zip: the four programs (never the miner), ltr-walletd's pages as web/walletd, the documents.
wsrc="$tmp/wsrc" wtarget="$tmp/wtarget/$RELEASE_WINDOWS_TRIPLE/release"
mkdir -p "$wsrc/apps/wallet-web/dist" "$wtarget" "$tmp/wbin"
printf '<!doctype html>\n' >"$wsrc/apps/wallet-web/dist/index.html"
printf 'readme\n' >"$wsrc/README.md" && printf 'security\n' >"$wsrc/SECURITY.md"
mkdir -p "$wsrc/contrib/windows" && printf 'windows quick start\n' >"$wsrc/contrib/windows/WINDOWS.txt"
for b in "${RELEASE_WINDOWS_BINS[@]}" ltr-miner; do
  mkpe "$wtarget/$b.exe" 0 && printf 'KERNEL32.dll\n' >"$wtarget/$b.exe.imports"
done
printf '#!/bin/sh\nprintf "\\tDLL Name: KERNEL32.dll\\n"\n' >"$tmp/wbin/x86_64-w64-mingw32-objdump"
chmod 0755 "$tmp/wbin/x86_64-w64-mingw32-objdump"
st=0
PATH="$tmp/wbin:$PATH" release_windows_zip "$wsrc" "$tmp/wtarget" "$tmp/wstage" "$tmp/wout" 0.1.0 1795392000 >"$tmp/out" 2>&1 || st=$?
wlist="$(python3 -I -c 'import sys, zipfile; print(" ".join(sorted(i.filename for i in zipfile.ZipFile(sys.argv[1]).infolist() if not i.is_dir())))' \
  "$tmp/wout/lataris-0.1.0-$RELEASE_WINDOWS_TRIPLE.zip" 2>&1 || true)"
w="lataris-0.1.0-$RELEASE_WINDOWS_TRIPLE"
[ "$st" = 0 ] && [ "$wlist" = "$w/README.md $w/SECURITY.md $w/WINDOWS.txt $w/bin/lataris-cli.exe $w/bin/latarisd.exe $w/bin/ltr-wallet-cli.exe $w/bin/ltr-walletd.exe $w/web/walletd/index.html" ] &&
  ok "release_windows_zip: the four programs, no miner, web/walletd, README, SECURITY and WINDOWS.txt" ||
  bad "release_windows_zip: exit $st, $wlist, $(cat "$tmp/out")"

# release_windows_miner_zip: ltr-miner.exe, the README and the licences, and the DLL gate. Nothing else, and
# the program zip above has no miner.
mkdir -p "$wsrc/contrib/windows-miner"
printf 'miner readme\n' >"$wsrc/contrib/windows-miner/README.txt"
printf 'licence\n' >"$wsrc/LICENSE"
st=0
PATH="$tmp/wbin:$PATH" release_windows_miner_zip "$wsrc" "$tmp/wtarget" "$tmp/wstage" "$tmp/wout" 0.1.0 1795392000 >"$tmp/out" 2>&1 || st=$?
mlist="$(python3 -I -c 'import sys, zipfile; print(" ".join(sorted(i.filename for i in zipfile.ZipFile(sys.argv[1]).infolist() if not i.is_dir())))' \
  "$tmp/wout/lataris-miner-0.1.0-$RELEASE_WINDOWS_TRIPLE.zip" 2>&1 || true)"
m="lataris-miner-0.1.0-$RELEASE_WINDOWS_TRIPLE"
[ "$st" = 0 ] && [ "$mlist" = "$m/LICENSE $m/README.txt $m/ltr-miner.exe" ] &&
  ok "release_windows_miner_zip: ltr-miner.exe, README.txt and the licence, nothing else" ||
  bad "release_windows_miner_zip: exit $st, $mlist, $(cat "$tmp/out")"
grep -q "KERNEL32" "$tmp/out" && ok "release_windows_miner_zip: the DLL gate ran on the miner" || bad "release_windows_miner_zip: no DLL check in: $(cat "$tmp/out")"

# The Windows installer and the miner's zip are a pair: the app in the installer holds the SHA-256 of the zip's
# ltr-miner.exe. A fake 7z prints the app from FILE.app, as `7z e -so FILE lataris-desktop.exe` would.
pair="$tmp/pair"
mkdir -p "$pair/good" "$pair/other" "$pair/bin"
python3 -I - "$pair" <<'EOF'
import sys, zipfile
d = sys.argv[1]
for kind, body in (("good", b"miner A"), ("other", b"miner B")):
    with zipfile.ZipFile(f"{d}/{kind}/lataris-miner-0.1.0-x86_64-pc-windows-gnu.zip", "w") as z:
        z.writestr("lataris-miner-0.1.0-x86_64-pc-windows-gnu/ltr-miner.exe", body)
EOF
hash_a="$(printf 'miner A' | sha256sum | cut -d' ' -f1)"
printf '#!/bin/sh\ncat "$6.app" 2>/dev/null\n' >"$pair/bin/7z" && chmod 0755 "$pair/bin/7z"
for kind in good other; do
  printf 'installer\n' >"$pair/$kind/Lataris_0.1.0_x64-setup.exe"
done
printf 'MZ...%s...' "$hash_a" >"$pair/good/Lataris_0.1.0_x64-setup.exe.app"
printf 'MZ...%s...' "$(printf 'miner A' | sha256sum | cut -d' ' -f1 | tr 0-9a-f 1-9a-f0)" >"$pair/other/Lataris_0.1.0_x64-setup.exe.app"
paircheck() {   # paircheck DIR: the status and the words of release.sh --check-windows-pair
  RELEASE_7Z="$pair/bin/7z" bash "$ROOT/scripts/release.sh" --check-windows-pair "$1" 2>&1
}
st=0; out="$(paircheck "$pair/good")" || st=$?
[ "$st" = 0 ] && ok "release.sh --check-windows-pair: the installer built for the miner's zip passes" || bad "pair check of a pair: exit $st, $out"
# The same installer with another miner zip (the miner replaced without the installer) fails, and so does the reverse.
cp "$pair/other/lataris-miner-0.1.0-x86_64-pc-windows-gnu.zip" "$pair/good/lataris-miner-0.1.0-x86_64-pc-windows-gnu.zip"
st=0; out="$(paircheck "$pair/good")" || st=$?
{ [ "$st" = 1 ] && grep -q "are a pair" <<<"$out"; } && ok "release.sh --check-windows-pair: a miner zip replaced without the installer fails" || bad "replaced miner zip: exit $st, $out"
# An installer built for another miner (replaced without the miner zip, which is still A's) fails.
mkdir -p "$pair/repl"
python3 -I - "$pair/repl" <<'EOF'
import sys, zipfile
with zipfile.ZipFile(f"{sys.argv[1]}/lataris-miner-0.1.0-x86_64-pc-windows-gnu.zip", "w") as z:
    z.writestr("lataris-miner-0.1.0-x86_64-pc-windows-gnu/ltr-miner.exe", b"miner A")
EOF
printf 'installer\n' >"$pair/repl/Lataris_0.1.0_x64-setup.exe"
printf 'MZ...%s...' "$(printf 'miner C' | sha256sum | cut -d' ' -f1)" >"$pair/repl/Lataris_0.1.0_x64-setup.exe.app"
st=0; out="$(paircheck "$pair/repl")" || st=$?
{ [ "$st" = 1 ] && grep -q "are a pair" <<<"$out"; } && ok "release.sh --check-windows-pair: an installer replaced without the miner zip fails" || bad "replaced installer: exit $st, $out"
rm "$pair/other/Lataris_0.1.0_x64-setup.exe.app"
st=0; out="$(paircheck "$pair/other")" || st=$?
{ [ "$st" = 1 ] && grep -q "cannot read lataris-desktop.exe" <<<"$out"; } && ok "release.sh --check-windows-pair: an installer that cannot be read fails" || bad "unreadable installer: exit $st, $out"
rm "$pair/good/lataris-miner-0.1.0-x86_64-pc-windows-gnu.zip"
st=0; out="$(paircheck "$pair/good")" || st=$?
{ [ "$st" = 1 ] && grep -q "exactly one" <<<"$out"; } && ok "release.sh --check-windows-pair: an installer without a miner zip fails" || bad "no miner zip: exit $st, $out"

# The Windows quick start names the data folder the programs really default to (ltr-rpc's datadir.rs, which
# latarisd, ltr-walletd, lataris-cli, ltr-wallet-cli and ltr-miner share): %LOCALAPPDATA%\Lataris.
if grep -qF 'join("Lataris")' "$ROOT/crates/ltr-rpc/src/datadir.rs" && grep -qF 'LOCALAPPDATA%\Lataris' "$ROOT/contrib/windows/WINDOWS.txt" &&
  grep -qF 'LOCALAPPDATA%\Lataris' "$ROOT/contrib/windows-miner/README.txt"; then
  ok "WINDOWS.txt and the miner's README name the programs' default data folder, %LOCALAPPDATA%\\Lataris"
else
  bad "WINDOWS.txt or the miner's README does not name the default data folder of crates/ltr-rpc/src/datadir.rs"
fi

# release.sh refuses bad arguments before it builds anything.
expect 2 "unknown option --frobnicate" "an unknown option is refused" -- --frobnicate
expect 2 "sign needs --signer" "--sign without --signer is refused" -- --sign "$tmp/alice"
expect 2 "one commit at most" "two commits are refused" -- HEAD HEAD
expect 2 "refusing to empty" "--dist / is refused" -- --dist /
expect 2 "work needs a value" "--work without a value is refused" -- --work
for c in /lataris-windows /lataris-windows/w /; do
  RELEASE_CONTAINER_DIR="$c" expect 2 "may not be /lataris-windows" \
    "RELEASE_CONTAINER_DIR $c is refused (the Windows files are built from /lataris-windows)" -- --in-image
done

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

# The Windows release: the image carries the windows-gnu target, MinGW and NSIS, and tauri's NSIS plugin
# ahead of time, with the exact hashes the Tauri CLI's bundler checks before it would download one
# (tauri-bundler 2.11.1, src/bundle/windows/nsis/mod.rs, NSIS_PLUGINS; the bundler of @tauri-apps/cli 2.13.1;
# its NSIS_PLUGINS is the same as tauri-bundler 2.11.0's, the bundler of the CLI 2.13.0: read in tauri-apps/tauri
# at commit e8a7986, the one npm names as the CLI 2.13.1's gitHead).
# A new CLI may pin another plugin: then these values, and the Dockerfile's, follow its NSIS_PLUGINS. It may
# also change the bundler's NSIS template and the files it includes (includes/*.nsh, which the bundler gives
# the installer as they are): the repository's template, windows/installer.nsi, is then taken again from
# the new bundler, its changes repeated (the header of that file), or the installer no longer compiles.
cli_version="$(python3 -I -c 'import json, sys; print(json.load(open(sys.argv[1]))["devDependencies"]["@tauri-apps/cli"])' \
  "$ROOT/apps/desktop/package.json")"
if [ "$cli_version" = 2.13.1 ]; then
  ok "the Tauri CLI is 2.13.1 (tauri-bundler 2.11.1, nsis_tauri_utils 0.6.1)"
else
  bad "the Tauri CLI is $cli_version: check its bundler's NSIS_PLUGINS and update the image's LATARIS_NSIS_TAURI_UTILS_* and this test, and take its bundler's NSIS template again (windows/installer.nsi)"
fi
grep -qF "template of tauri-bundler 2.11.1 (the bundler of @tauri-apps/cli 2.13.1;" "$nsi" &&
  ok "installer.nsi is the template of the CLI's bundler (tauri-bundler 2.11.1), which also supplies the files it includes" ||
  bad "installer.nsi is not the template of the CLI 2.13.1's bundler (tauri-bundler 2.11.1): its header says another"
for pair in \
  LATARIS_NSIS_TAURI_UTILS_VERSION=0.6.1 \
  LATARIS_NSIS_TAURI_UTILS_SHA256=83aede92017ac290a7f2bd606b01950cab2c0e88093d5f2dc9d2ae83bd94db96 \
  LATARIS_NSIS_TAURI_UTILS_X86_UNICODE_SHA256=fc918620b9b0cf5166bf2d341e961c60a10b27161f668225e6bff41e5371a8b9 \
  LATARIS_NSIS_TAURI_UTILS_X86_ANSI_SHA256=f4987cf181a1b52dcdce0fc0ce5e1674bee9b6d10bda9bfd69e136b36d517014 \
  LATARIS_NSIS_TAURI_UTILS_AMD64_UNICODE_SHA256=5dc24f5ceb783d7e90bfbe62548cfbb059b1cb9ad7618cbdbfa28fa5d3b992d6; do
  grep -qE "^ *(ENV +)?${pair}( |\\\\|$)" "$dockerfile" && ok "the image pins $pair" || bad "the Dockerfile does not pin $pair"
done
# shellcheck disable=SC2016 # the Dockerfile's lines, as written
grep -q 'nsis_tauri_utils-v${LATARIS_NSIS_TAURI_UTILS_VERSION}/nsis_tauri_utils.zip' "$dockerfile" &&
  grep -q 'NSIS-plugins/nsis_tauri_utils-${LATARIS_NSIS_TAURI_UTILS_VERSION}' "$dockerfile" &&
  ok "the plugin is placed where the bundler looks (<cache>/tauri/NSIS-plugins/nsis_tauri_utils-VERSION)" ||
  bad "the Dockerfile does not place nsis_tauri_utils in <cache>/tauri/NSIS-plugins/nsis_tauri_utils-VERSION"
grep -qE 'rustup target add x86_64-pc-windows-gnu' "$dockerfile" && ok "the image adds the x86_64-pc-windows-gnu target" ||
  bad "the Dockerfile does not add the x86_64-pc-windows-gnu target"
# The browser wallet (wasm32): the target, and wasm-bindgen-cli at the version of wasm-bindgen in Cargo.lock (the
# CLI and the crate must match), built --locked from the crate checked by SHA-256.
grep -qE 'rustup target add wasm32-unknown-unknown' "$dockerfile" && ok "the image adds the wasm32-unknown-unknown target" ||
  bad "the Dockerfile does not add the wasm32-unknown-unknown target"
lock_wb="$(awk '/^name = "wasm-bindgen"$/ { getline; gsub(/version = |"/, ""); print; exit }' "$ROOT/Cargo.lock")"
img_wb="$(sed -n 's/^ *\(ENV \)\{0,1\}LATARIS_WASM_BINDGEN_VERSION=\([^ ]*\).*/\2/p' "$dockerfile")"
if [ -z "$lock_wb" ]; then
  ok "Cargo.lock has no wasm-bindgen (nothing to match)"
elif [ "$img_wb" = "$lock_wb" ]; then
  ok "wasm-bindgen-cli in the image is $img_wb, the wasm-bindgen of Cargo.lock"
else
  bad "the image's wasm-bindgen-cli is '$img_wb', Cargo.lock's wasm-bindgen is $lock_wb"
fi
# shellcheck disable=SC2016 # the Dockerfile's line, as written
grep -qF 'cargo install --locked --quiet --path "/tmp/wasm-bindgen-cli-${LATARIS_WASM_BINDGEN_VERSION}"' "$dockerfile" &&
  ok "wasm-bindgen-cli is built --locked from the checked crate" || bad "wasm-bindgen-cli is not built --locked from the checked crate"
for p in gcc-mingw-w64-x86-64-win32 binutils-mingw-w64-x86-64 mingw-w64-x86-64-dev nsis p7zip-full; do
  grep -qE "^ +$p=[^ ]+ ?\\\\?;?$" "$dockerfile" && ok "the image installs $p at a version" || bad "the Dockerfile does not install $p"
done
# RandomX (crates/ltr-randomx) is C++: the Linux and Windows C++ compilers, at a version.
for p in 'g\+\+' 'g\+\+-12' 'g\+\+-mingw-w64-x86-64-win32'; do
  grep -qE "^ +$p=[^ ]+ ?\\\\?;?$" "$dockerfile" && ok "the image installs ${p//\\/} at a version" ||
    bad "the Dockerfile does not install ${p//\\/}"
done

# The Tauri CLI needs the appindicator library on the build system for any target (the app has a tray icon),
# and the .deb names it: the image installs it at a version, bundle-linux.sh and verify-bundle.mjs name it.
grep -qE "^ +libayatana-appindicator3-dev=[^ ]+ ?\\\\?;?$" "$dockerfile" &&
  ok "the image installs libayatana-appindicator3-dev at a version" || bad "the Dockerfile does not install libayatana-appindicator3-dev"
grep -qF 'depends="$depends, libayatana-appindicator3-1"' "$ROOT/apps/desktop/scripts/bundle-linux.sh" &&
  grep -qF '"libayatana-appindicator3-1"' "$ROOT/apps/desktop/scripts/verify-bundle.mjs" &&
  ok "the .deb names libayatana-appindicator3-1 and verify-bundle.mjs requires it" || bad "the .deb does not name libayatana-appindicator3-1"
# The AppImage carries the tray icon's libraries (tray-icon loads them with dlopen, so linuxdeploy does not
# follow them): bundle-linux.sh passes each to linuxdeploy, stage-lib.mjs lists them, verify-bundle.mjs checks them.
tray_ok=1
for lib in libayatana-appindicator3.so.1 libayatana-indicator3.so.7 libayatana-ido3-0.4.so.0 libdbusmenu-gtk3.so.4 libdbusmenu-glib.so.4; do
  grep -qF "$lib" "$ROOT/apps/desktop/scripts/bundle-linux.sh" && grep -qF "\"$lib\"" "$ROOT/apps/desktop/scripts/stage-lib.mjs" || tray_ok=0
done
grep -qF 'trayLibraryProblems(' "$ROOT/apps/desktop/scripts/verify-bundle.mjs" && grep -qF '"${tray_libraries[@]}"' "$ROOT/apps/desktop/scripts/bundle-linux.sh" || tray_ok=0
[ "$tray_ok" = 1 ] && ok "the AppImage carries the tray icon's five libraries and verify-bundle.mjs checks them" ||
  bad "the AppImage does not carry the tray icon's libraries, or verify-bundle.mjs does not check them"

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

# ---- the browser wallet's release files (release_wallet_files, SHA256SUMS.wallet; nothing is built) --------------
# The wallet's service worker (apps/wallet-web/src/sw) checks a new build against /release/current.json,
# /release/SHA256SUMS (which lists its /sw.js) and /release/SHA256SUMS.<name>.sig, namespace lataris-release.
# release.sh sources release-env.sh and defines release_wallet_check only when it runs, so take both here.
# BUILD: the number build.json holds (SOURCE_DATE_EPOCH of the build), which current.json repeats.
BUILD=1795392000
eval "$(sed -n '/^release_wallet_check() {/,/^}/p' "$ROOT/scripts/release.sh")"
wallet_tree() {   # wallet_tree DIR: what apps/wallet-web's browser build writes, the pinned service worker included
  rm -rf "$1" && mkdir -p "$1/assets" "$1/vault"
  printf '<!doctype html><title>wallet</title>\n' >"$1/index.html"
  printf 'service worker\n' >"$1/sw.js"
  printf '{"hash":"abc","number":%s}\n' "$BUILD" >"$1/build.json"
  printf 'console.log(1)\n' >"$1/assets/index-0a1b2c3d.js"
  printf 'body{}\n' >"$1/assets/index-4e5f6a7b.css"
  printf 'worker\n' >"$1/vault/worker-0123456789ab.js"
  # The installable page's web app manifest (vite/manifest.ts) and its icons, files of the build like the rest.
  printf '{"name":"Lataris Wallet"}\n' >"$1/manifest.webmanifest"
  printf 'png\n' >"$1/icon-192.png"
  printf 'png\n' >"$1/icon-512.png"
  printf '\0asm\1\0\0\0' >"$1/vault/core-0123456789ab.wasm"
}
wallet_tree "$tmp/wt1"
release_wallet_files "$tmp/wt1" 0.1.0
want="$(printf 'wallet/assets/index-0a1b2c3d.js\nwallet/assets/index-4e5f6a7b.css\nwallet/build.json\nwallet/icon-192.png\nwallet/icon-512.png\nwallet/index.html\nwallet/manifest.webmanifest\nwallet/release/current.json\nwallet/sw.js\nwallet/vault/core-0123456789ab.wasm\nwallet/vault/worker-0123456789ab.js')"
got="$(sed -E 's/^[0-9a-f]{64}  //' "$tmp/wt1/release/SHA256SUMS")"
[ "$got" = "$want" ] && ok "release/SHA256SUMS lists every served file once, sorted, by its path in web/ (wallet/sw.js, wallet/release/current.json, the manifest and its icons, the app's files)" ||
  bad "release/SHA256SUMS lists: $got"
(mkdir -p "$tmp/wt1p" && ln -sfn "$tmp/wt1" "$tmp/wt1p/wallet" && cd "$tmp/wt1p" && sha256sum --strict -c wallet/release/SHA256SUMS >/dev/null) &&
  ok "the listed hashes are the files' SHA-256 (checked from web/, as the names say)" || bad "the hashes of release/SHA256SUMS do not match the files"
# What the service worker asks (manifest.ts): a line whose file name is sw.js, with the SHA-256 of the sw.js it serves.
grep -qxF "$(sha256sum <"$tmp/wt1/sw.js" | cut -d' ' -f1)  wallet/sw.js" "$tmp/wt1/release/SHA256SUMS" &&
  ok "the line for wallet/sw.js carries the SHA-256 of the served /sw.js" || bad "no line of wallet/sw.js with its SHA-256"
grep -qxF "$(sha256sum <"$tmp/wt1/release/current.json" | cut -d' ' -f1)  wallet/release/current.json" "$tmp/wt1/release/SHA256SUMS" &&
  ok "the notice is signed with the sums: wallet/release/current.json is listed with its SHA-256" || bad "current.json is not in the sums"
[ "$(cat "$tmp/wt1/release/current.json")" = "$(printf '{\n  "build": %s,\n  "version": "0.1.0"\n}' "$BUILD")" ] &&
  ok "release/current.json holds the build number of build.json and the version" || bad "current.json: $(cat "$tmp/wt1/release/current.json")"
# A function of the contents only: other dates, modes and the directory change nothing.
wallet_tree "$tmp/wt2"
touch -d @1000000000 "$tmp/wt2/sw.js" "$tmp/wt2/assets/index-0a1b2c3d.js"
chmod 0600 "$tmp/wt2/index.html"
release_wallet_files "$tmp/wt2" 0.1.0
cmp -s "$tmp/wt1/release/SHA256SUMS" "$tmp/wt2/release/SHA256SUMS" && cmp -s "$tmp/wt1/release/current.json" "$tmp/wt2/release/current.json" &&
  ok "the release files are the same from another directory, with other dates and modes" || bad "release_wallet_files depends on dates, modes or the directory"
release_wallet_check "$tmp/wt1" 0.1.0 && ok "release_wallet_check passes a good tree" || bad "release_wallet_check refuses a good tree"
# The testnet's build is web/wallet-testnet: its sums name every file under wallet-testnet/, so one network's
# signed sums never pass for the other's (the service worker checks its own folder's names).
wallet_tree "$tmp/wtt"
release_wallet_files "$tmp/wtt" 0.1.0 wallet-testnet
grep -qxF "$(sha256sum <"$tmp/wtt/sw.js" | cut -d' ' -f1)  wallet-testnet/sw.js" "$tmp/wtt/release/SHA256SUMS" &&
  ! grep -q '  wallet/' "$tmp/wtt/release/SHA256SUMS" &&
  ok "the testnet's build lists its files as wallet-testnet/…" || bad "the testnet's sums are not under wallet-testnet/"
release_wallet_check "$tmp/wtt" 0.1.0 wallet-testnet && ok "release_wallet_check passes the testnet's tree as wallet-testnet" ||
  bad "release_wallet_check refuses the testnet's tree"
st=0; release_wallet_check "$tmp/wtt" 0.1.0 wallet >/dev/null 2>"$tmp/err" || st=$?
[ "$st" != 0 ] && grep -q "outside wallet/" "$tmp/err" && ok "the testnet's tree checked as main's (wallet) is refused" ||
  bad "the testnet's tree passed as main's: exit $st"
# The tree is refused when it is not a browser build, has a release/ already, a link, an odd name or version.
wallet_tree "$tmp/wt3"
rm "$tmp/wt3/sw.js"
st=0; release_wallet_files "$tmp/wt3" 0.1.0 >/dev/null 2>"$tmp/err" || st=$?
[ "$st" != 0 ] && grep -q "not a browser build" "$tmp/err" && [ ! -e "$tmp/wt3/release" ] && ok "a build without sw.js is refused, nothing written" || bad "no sw.js: exit $st"
st=0; release_wallet_files "$tmp/wt1" 0.1.0 >/dev/null 2>"$tmp/err" || st=$?
[ "$st" != 0 ] && grep -q "already has a release/" "$tmp/err" && ok "a build that has a release/ already is refused" || bad "existing release/: exit $st"
wallet_tree "$tmp/wt3"
printf '{"hash":"abc"}\n' >"$tmp/wt3/build.json"
st=0; release_wallet_files "$tmp/wt3" 0.1.0 >/dev/null 2>"$tmp/err" || st=$?
[ "$st" != 0 ] && grep -q "no usable build number" "$tmp/err" && [ ! -e "$tmp/wt3/release" ] && ok "a build without a build number (no SOURCE_DATE_EPOCH) is refused" || bad "no build number: exit $st"
wallet_tree "$tmp/wt3"
printf '"ltr_wallet_new", "ltr_test_net_build"' >"$tmp/wt3/vault/core-0123456789ab.wasm"
st=0; release_wallet_files "$tmp/wt3" 0.1.0 >/dev/null 2>"$tmp/err" || st=$?
[ "$st" != 0 ] && grep -q "regtest wallet core" "$tmp/err" && [ ! -e "$tmp/wt3/release" ] && ok "a build with the regtest core (ltr_test_net_build) is refused" || bad "regtest core: exit $st"
wallet_tree "$tmp/wt3"
ln -s index.html "$tmp/wt3/link.html"
st=0; release_wallet_files "$tmp/wt3" 0.1.0 >/dev/null 2>"$tmp/err" || st=$?
[ "$st" != 0 ] && grep -q "not a plain file" "$tmp/err" && ok "a symbolic link in the build is refused" || bad "link: exit $st"
wallet_tree "$tmp/wt3"
printf 'x\n' >"$tmp/wt3/two words.js"
st=0; release_wallet_files "$tmp/wt3" 0.1.0 >/dev/null 2>"$tmp/err" || st=$?
[ "$st" != 0 ] && ok "a file name with a space is refused (sha256sum could not write it back)" || bad "odd name: exit $st"
wallet_tree "$tmp/wt3"
st=0; release_wallet_files "$tmp/wt3" '1.0 "x' >/dev/null 2>"$tmp/err" || st=$?
[ "$st" != 0 ] && grep -q "not a version" "$tmp/err" && ok "a version the service worker would not show is refused" || bad "bad version: exit $st"
# release_wallet_check catches what the signature would otherwise vouch for.
wallet_check_fails() {   # wallet_check_fails DESCRIPTION PATTERN DIR [VERSION]
  local what="$1" pattern="$2" st=0
  shift 2
  release_wallet_check "$@" >/dev/null 2>"$tmp/err" || st=$?
  if [ "$st" != 0 ] && grep -qE "$pattern" "$tmp/err"; then ok "$what"; else bad "$what: exit $st: $(cat "$tmp/err")"; fi
}
cp -R "$tmp/wt1" "$tmp/wc1" && printf 'tampered\n' >>"$tmp/wc1/assets/index-0a1b2c3d.js"
wallet_check_fails "a changed file fails the wallet's sums" "do not match" "$tmp/wc1"
cp -R "$tmp/wt1" "$tmp/wc2" && printf 'x\n' >"$tmp/wc2/assets/extra.js"
wallet_check_fails "a file the wallet's sums do not list fails" "does not name exactly" "$tmp/wc2"
cp -R "$tmp/wt1" "$tmp/wc3" && grep -v ' wallet/sw.js$' "$tmp/wt1/release/SHA256SUMS" >"$tmp/wc3/release/SHA256SUMS"
rm "$tmp/wc3/sw.js"
wallet_check_fails "sums without wallet/sw.js fail" "does not (list|name exactly)|lack" "$tmp/wc3"
cp -R "$tmp/wt1" "$tmp/wc6" && sed -E 's# wallet/sw.js$# sw.js#' "$tmp/wt1/release/SHA256SUMS" >"$tmp/wc6/release/SHA256SUMS"
wallet_check_fails "a sw.js named without wallet/ (a sw.js of any folder) fails" "outside wallet/" "$tmp/wc6"
cp -R "$tmp/wt1" "$tmp/wc7" && sed -E 's# wallet/sw.js$# website/sw.js#' "$tmp/wt1/release/SHA256SUMS" >"$tmp/wc7/release/SHA256SUMS"
wallet_check_fails "a sw.js listed under another folder fails" "outside wallet/" "$tmp/wc7"
cp -R "$tmp/wt1" "$tmp/wc8" && printf '{"build": %s, "version": "0.1.0"}\n' "$((BUILD - 1))" >"$tmp/wc8/release/current.json"
(cd "$tmp/wc8" && { grep -v ' wallet/release/current.json$' release/SHA256SUMS; echo "$(sha256sum <release/current.json | cut -d' ' -f1)  wallet/release/current.json"; } >s && mv s release/SHA256SUMS)
wallet_check_fails "a current.json whose build is not the build's own number fails" "service worker's own number" "$tmp/wc8"
cp -R "$tmp/wt1" "$tmp/wc9" && printf '"ltr_test_net_build"' >"$tmp/wc9/vault/core-0123456789ab.wasm"
(cd "$tmp/wc9" && { grep -v ' wallet/vault/core-' release/SHA256SUMS; echo "$(sha256sum <vault/core-0123456789ab.wasm | cut -d' ' -f1)  wallet/vault/core-0123456789ab.wasm"; } | LC_ALL=C sort -k2 >s && mv s release/SHA256SUMS)
wallet_check_fails "a regtest core in the tarball's web/wallet fails" "regtest wallet core" "$tmp/wc9"
cp -R "$tmp/wt1" "$tmp/wc4"
wallet_check_fails "current.json of another version fails" "says 0.1.0, the release is 0.2.0" "$tmp/wc4" 0.2.0
printf '{"build": %s, "version": 1}\n' "$BUILD" >"$tmp/wc4/release/current.json"
(cd "$tmp/wc4" && { grep -v ' wallet/release/current.json$' release/SHA256SUMS; echo "$(sha256sum <release/current.json | cut -d' ' -f1)  wallet/release/current.json"; } >s && mv s release/SHA256SUMS)
wallet_check_fails "a current.json without a version string fails" "not a version" "$tmp/wc4"
cp -R "$tmp/wt1" "$tmp/wc5" && printf 'x\n' >"$tmp/wc5/release/install.sh"
wallet_check_fails "an extra file in release/ fails" "does not name exactly|holds more than" "$tmp/wc5"

# The release's file list holds SHA256SUMS.wallet and SHA256SUMS.wallet-testnet exactly when wallet-web has a browser build.
got="$(release_artifacts "$tmp/bw" 0.1.0 x86_64-unknown-linux-gnu 0 0 | tr '\n' ' ')"
[ "$got" = "SHA256SUMS.wallet SHA256SUMS.wallet-testnet lataris-0.1.0-x86_64-unknown-linux-gnu.tar.gz lataris-0.1.0.cdx.json lataris-pos-0.1.0.tar.gz latest.json " ] &&
  ok "with a browser build the release holds SHA256SUMS.wallet and SHA256SUMS.wallet-testnet" || bad "release_artifacts with a browser build: $got"
grep -q 'SHA256SUMS.wallet' <<<"$(release_artifacts "$tmp/conf" 0.1.0 x86_64-unknown-linux-gnu 0 0)" &&
  bad "SHA256SUMS.wallet without a browser build" || ok "without a browser build there is no SHA256SUMS.wallet"
# shellcheck disable=SC2016 # the lines of release.sh, as written
if grep -qF "release_build_wasm '\$src' '\$work/target-wasm-\$wnet' '\$work/wallet-wasm-\$wnet/pkg' '\$wnet'" "$ROOT/scripts/release.sh" &&
  grep -qF "LTR_WALLET_WASM_DIR='\$work/wallet-wasm-\$wnet/pkg' pnpm run build" "$ROOT/scripts/release.sh" &&
  grep -qF 'wallet_stage "$dest/$wname" "$version" "$sums/SHA256SUMS.$wname" "$wname"' "$ROOT/scripts/release.sh" &&
  grep -qF 'stage_browser_wallets "$src" "$stage/$name/web" "$version" "$dist"' "$ROOT/scripts/release.sh"; then
  ok "release.sh builds each network's wallet core, its browser wallet from it, its release files and SHA256SUMS.<name>"
else
  bad "release.sh does not build the browser wallet's core and release files as it should"
fi
grep -qF -- '--remap-path-prefix=$src=/lataris' <<<"$(declare -f release_build_wasm)" && grep -qF -- '-ffile-prefix-map=$src=/lataris' <<<"$(declare -f release_build_wasm)" &&
  ok "the wallet core is built with the source and cargo paths remapped, as the binaries are" || bad "release_build_wasm does not remap paths"
# repro.sh (and release.sh) hand release_build to a fresh bash with declare -f: every function it calls must go
# along (a missing release_remap_check once ended repro.sh with "command not found").
# shellcheck disable=SC2016 # the line of repro.sh, as written
if grep -qF '$(declare -f release_remap_check release_build)' "$ROOT/scripts/repro.sh"; then
  got="$(bash -c "$(declare -f release_remap_check release_build); release_build '$tmp' '$tmp/t'" 2>&1 </dev/null; echo "rc=$?")"
  # (cargo finds no workspace in the empty directory and stops at once; only a missing function is looked for)
  grep -q "command not found" <<<"$got" && bad "repro.sh: a function release_build calls is not declared: $got" ||
    ok "repro.sh declares release_remap_check beside release_build"
else
  bad "repro.sh does not declare release_remap_check for release_build"
fi
expect 2 "may not be called wallet" "a signer named wallet is refused (SHA256SUMS.wallet.<name>.sig would be ambiguous)" -- \
  --sign "$tmp/alice" --signer wallet
expect 2 "may not be called wallet-testnet" "a signer named wallet-testnet is refused (SHA256SUMS.wallet-testnet is the testnet wallet's sums)" -- \
  --sign "$tmp/alice" --signer wallet-testnet
expect 2 "nothing to sign" "--wallet-only with --sign is refused" -- --wallet-only --sign "$tmp/alice" --signer alice

# A release with a browser wallet verifies only if SHA256SUMS.wallet is signed by two keys, is the tarball's
# web/wallet/release/SHA256SUMS, and the tarball's wallet matches it.
wallet_release() {   # wallet_release DIR: tarball with web/wallet, SHA256SUMS.wallet, SHA256SUMS signed by alice and bob
  local top=lataris-0.1.0-x86_64-unknown-linux-gnu k
  rm -rf "$1" "$tmp/wr-stage" && mkdir -p "$1" "$tmp/wr-stage/$top/web" "$tmp/wr-stage/$top/bin"
  wallet_tree "$tmp/wr-stage/$top/web/wallet"
  release_wallet_files "$tmp/wr-stage/$top/web/wallet" 0.1.0
  printf 'program\n' >"$tmp/wr-stage/$top/bin/latarisd"
  release_tar "$tmp/wr-stage" "$top" "$1/$top.tar.gz" 1795392000
  cp "$tmp/wr-stage/$top/web/wallet/release/SHA256SUMS" "$1/SHA256SUMS.wallet"
  printf '{"bomFormat":"CycloneDX"}\n' >"$1/lataris-0.1.0.cdx.json"
  (cd "$1" && sha256sum "$top.tar.gz" SHA256SUMS.wallet lataris-0.1.0.cdx.json >SHA256SUMS)
  assemble "$1"
  for k in alice bob; do
    sign_file "$1" SHA256SUMS "$k" "$k" lataris-release
    sign_file "$1" SHA256SUMS.wallet "$k" "$k" lataris-release
  done
}
wallet_release "$tmp/w1"
expect 0 "OK: .*SHA256SUMS.wallet.*2 distinct keys.*web/wallet matches" "a release with SHA256SUMS.wallet signed by two keys, matching its tarball's web/wallet, verifies" -- \
  --verify "$tmp/w1" --signers "$tmp/signers-both"
# The signatures are the ones the service worker checks: provision.sh serves SHA256SUMS.wallet.<name>.sig as
# release/SHA256SUMS.<name>.sig, beside release/SHA256SUMS, and the page verifies them in namespace lataris-release.
mkdir -p "$tmp/w1x" && tar -xzf "$tmp/w1/lataris-0.1.0-x86_64-unknown-linux-gnu.tar.gz" -C "$tmp/w1x"
served="$tmp/w1x/lataris-0.1.0-x86_64-unknown-linux-gnu/web/wallet/release"
for k in alice bob; do cp "$tmp/w1/SHA256SUMS.wallet.$k.sig" "$served/SHA256SUMS.$k.sig"; done
good=0
for k in alice bob; do
  ssh-keygen -Y verify -f "$tmp/signers-both" -I "$k" -n lataris-release -s "$served/SHA256SUMS.$k.sig" <"$served/SHA256SUMS" >/dev/null 2>&1 && good=$((good + 1))
done
[ "$good" = 2 ] && ok "served as release/SHA256SUMS.<name>.sig, both signatures verify against release/SHA256SUMS (namespace lataris-release)" ||
  bad "the served signatures verify for $good of 2 keys"
release_wallet_check "$tmp/w1x/lataris-0.1.0-x86_64-unknown-linux-gnu/web/wallet" 0.1.0 &&
  ok "with the signatures beside them, the served release/ is still what release_wallet_check accepts" || bad "release/ with signatures is refused"
wallet_release "$tmp/w2"
rm "$tmp/w2/SHA256SUMS.wallet.bob.sig"
expect 1 "SHA256SUMS.wallet: valid signatures from 1 distinct key" "SHA256SUMS.wallet signed by one key fails" -- --verify "$tmp/w2" --signers "$tmp/signers-both"
wallet_release "$tmp/w3"
rm "$tmp/w3/SHA256SUMS.wallet.alice.sig" "$tmp/w3/SHA256SUMS.wallet.bob.sig"
expect 1 "SHA256SUMS.wallet: valid signatures from 0 distinct key" "SHA256SUMS.wallet unsigned fails" -- --verify "$tmp/w3" --signers "$tmp/signers-both"
wallet_release "$tmp/w4"
for k in alice bob; do cp "$tmp/w4/SHA256SUMS.$k.sig" "$tmp/w4/SHA256SUMS.wallet.$k.sig"; done
expect 1 "SHA256SUMS.wallet.alice.sig: NOT a valid signature" "the signatures of SHA256SUMS do not pass for SHA256SUMS.wallet" -- --verify "$tmp/w4" --signers "$tmp/signers-both"
# SHA256SUMS.wallet that is not the tarball's (signed, listed in SHA256SUMS, but not what the site would serve).
wallet_release "$tmp/w5"
printf '%s  index.html\n' "$(printf 'evil\n' | sha256sum | cut -d' ' -f1)" >"$tmp/w5/SHA256SUMS.wallet"
(cd "$tmp/w5" && sha256sum lataris-0.1.0-x86_64-unknown-linux-gnu.tar.gz SHA256SUMS.wallet lataris-0.1.0.cdx.json >SHA256SUMS)
assemble "$tmp/w5"
for k in alice bob; do
  rm "$tmp/w5/SHA256SUMS.wallet.$k.sig"
  sign_file "$tmp/w5" SHA256SUMS "$k" "$k" lataris-release
  sign_file "$tmp/w5" SHA256SUMS.wallet "$k" "$k" lataris-release
done
expect 1 "is not the tarball's web/wallet/release/SHA256SUMS" "a signed SHA256SUMS.wallet that is not the tarball's fails" -- --verify "$tmp/w5" --signers "$tmp/signers-both"
# A tarball whose web/wallet has a file its release/SHA256SUMS does not list (an injected script).
rm -rf "$tmp/w6" "$tmp/wr-stage"
wallet_release "$tmp/w6"
top=lataris-0.1.0-x86_64-unknown-linux-gnu
mkdir -p "$tmp/w6t" && tar -xzf "$tmp/w6/$top.tar.gz" -C "$tmp/w6t"
printf 'steal()\n' >"$tmp/w6t/$top/web/wallet/assets/inject.js"
release_tar "$tmp/w6t" "$top" "$tmp/w6/$top.tar.gz" 1795392000
(cd "$tmp/w6" && sha256sum "$top.tar.gz" SHA256SUMS.wallet lataris-0.1.0.cdx.json >SHA256SUMS)
assemble "$tmp/w6"
for k in alice bob; do sign_file "$tmp/w6" SHA256SUMS "$k" "$k" lataris-release; done
expect 1 "web/wallet" "a tarball whose web/wallet holds a file the wallet's sums do not list fails" -- --verify "$tmp/w6" --signers "$tmp/signers-both"
# Wallet signatures with no SHA256SUMS.wallet.
mac_release "$tmp/w7"
for k in alice bob; do cp "$tmp/w7/SHA256SUMS.$k.sig" "$tmp/w7/SHA256SUMS.wallet.$k.sig"; done
expect 1 "SHA256SUMS.wallet signatures without a SHA256SUMS.wallet" "wallet signatures without their sums file fail" -- --verify "$tmp/w7" --signers "$tmp/signers-both"
# The release without a browser wallet (no SHA256SUMS.wallet) still verifies as before.
expect 0 "OK" "a release without SHA256SUMS.wallet verifies as before" -- --verify "$tmp/m1" --signers "$tmp/signers-both"

# ---- the pay page inside ltr-walletd (release-env.sh, release_pay_page_check; docs/PAY.md) --------------------
# Every release builds the page before ltr-walletd, with LTR_PAY_PAGE=required, and checks the program for it.
pp="$tmp/paypage"
mkdir -p "$pp/apps/pay-page/dist/assets"
printf 'x assets/index-Ab12.js x assets/index-Cd34.css x' >"$pp/walletd"
pay_page() {   # pay_page STATUS PATTERN DESCRIPTION PROGRAM
  local got=0
  release_pay_page_check "$pp" "$4" >"$tmp/out" 2>&1 || got=$?
  if [ "$got" = "$1" ] && { [ -z "$2" ] || grep -qE "$2" "$tmp/out"; }; then ok "$3"; else bad "$3: exit $got, $(cat "$tmp/out")"; fi
}
pay_page 1 "was not built" "a release without the built pay page fails" "$pp/walletd"
printf '<!doctype html>' >"$pp/apps/pay-page/dist/index.html"
pay_page 1 "no files under assets" "a pay page without its script fails" "$pp/walletd"
printf 'js' >"$pp/apps/pay-page/dist/assets/index-Ab12.js"
printf 'css' >"$pp/apps/pay-page/dist/assets/index-Cd34.css"
pay_page 0 "" "an ltr-walletd with the pay page's files passes" "$pp/walletd"
printf 'x assets/index-Old0.js x assets/index-Cd34.css x' >"$pp/stale"
pay_page 1 "does not carry the pay page's assets/index-Ab12.js" "an ltr-walletd with another build's page fails" "$pp/stale"
printf 'x assets/index-Ab12.js x assets/index-Cd34.css x LTR_WALLET_PAY_TEST_NO_PAGE x' >"$pp/debug"
pay_page 1 "debug build" "an ltr-walletd that knows the tests' variable fails" "$pp/debug"
pay_page 1 "no program" "a missing ltr-walletd fails" "$pp/none"
# shellcheck disable=SC2016 # the lines of release.sh, as written
awk '/export LTR_PAY_PAGE=required/ { a = NR } /@ltr\/pay-page\.\.\./ { b = NR } /run_heavy release-bins/ { c = NR }
  /release_pay_page_check "\$src" "\$work\/target\/release\/ltr-walletd"/ { d = NR }
  /release_pay_page_check "\$src" "\$work\/target-windows\/\$RELEASE_WINDOWS_TRIPLE\/release\/ltr-walletd\.exe"/ { e = NR }
  END { exit !(a && a < b && b < c && c < d && d < e) }' "$ROOT/scripts/release.sh" &&
  ok "release.sh builds the pay page, requires it in both builds and checks both programs" ||
  bad "release.sh does not build, require and check the pay page"
# shellcheck disable=SC2016 # the lines of repro.sh, as written
awk '/export LTR_PAY_PAGE=required/ { a = NR } /release_pay_page_build .\$src. && release_build .\$src./ { b = NR }
  /release_pay_page_check "\$src" "\$work\/\$side\/target\/release\/ltr-walletd"/ { c = NR }
  END { exit !(a && a < b && b < c) }' "$ROOT/scripts/repro.sh" &&
  ok "repro.sh builds the pay page, requires it and checks each ltr-walletd" ||
  bad "repro.sh does not build, require and check the pay page"
grep -q '^RUN LTR_PAY_PAGE=required cargo build --release --locked' "$ROOT/contrib/deploy/Dockerfile" &&
  ok "the image's build requires the pay page" || bad "contrib/deploy/Dockerfile does not require the pay page"
if [ -d "$ROOT/.github/workflows" ]; then
  grep -q 'LTR_PAY_PAGE: required' "$ROOT/.github/workflows/release-desktop.yml" &&
    ok "the macOS release build requires the pay page" || bad "release-desktop.yml does not require the pay page"
fi

if [ "$fails" -gt 0 ]; then
  echo "release_test.sh: $fails FAILED" >&2
  exit 1
fi
echo "release_test.sh: all passed"
