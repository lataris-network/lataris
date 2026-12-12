#!/usr/bin/env bash
# Check a built APK against the app's rules (docs/ANDROID.md, "Security"). Usage:
#   scripts/check-apk.sh <apk> [--smoke|--debug-signed]
#     --smoke         the emulator test build, which must carry the override (debug-signed)
#     --debug-signed  a test build of the release code signed with the debug key (build-apk.sh --debug-sign)
# Without either, the APK is a release: signed with the release key, never the Android debug key.
# Fails (exit 1) on the first rule broken.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=env.sh
. "$here/env.sh"
apk="${1:?apk}"
smoke="${2:-}"
fail() { echo "FAIL: $*" >&2; exit 1; }
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

echo "== signature"
certs="$(apksigner verify --verbose --print-certs "$apk")"
head -4 <<<"$certs"
if grep -q "CN=Android Debug" <<<"$certs"; then
  case "$smoke" in
    --smoke | --debug-signed) echo "signed with the Android debug key (a test build)" ;;
    *) fail "signed with the Android debug key: a release APK is signed with the release key (docs/ANDROID.md, \"Release signing\")" ;;
  esac
fi

echo "== alignment (zip, 16 KB)"
zipalign -c -P 16 -v 4 "$apk" | tail -2

echo "== manifest"
aapt2 dump badging "$apk" > "$tmp/badging.txt"
aapt2 dump xmltree --file AndroidManifest.xml "$apk" > "$tmp/manifest.txt"
perms="$(grep -o "uses-permission: name='[^']*'" "$tmp/badging.txt" | sed "s/.*name='//;s/'//" | sort | tr '\n' ' ')"
echo "permissions: $perms"
for p in $perms; do
  case "$p" in
    android.permission.INTERNET|android.permission.ACCESS_NETWORK_STATE) ;;
    *.DYNAMIC_RECEIVER_NOT_EXPORTED_PERMISSION) ;;  # added by AndroidX for every app
    # Biometric unlock (androidx.biometric's manifest): normal permissions, granted at install, never asked for.
    # USE_FINGERPRINT is the one Android 8 and 8.1 use.
    android.permission.USE_BIOMETRIC|android.permission.USE_FINGERPRINT) ;;
    android.permission.ACCESS_LOCAL_NETWORK)         # the emulator smoke build's host loopback only
      [ "$smoke" = "--smoke" ] || fail "a release build asks for the local network" ;;
    *) fail "unexpected permission $p" ;;
  esac
done
grep -Eq "allowBackup.*=(false|\(type 0x12\)0x0)" "$tmp/manifest.txt" || fail "android:allowBackup is not false"
grep -q "dataExtractionRules" "$tmp/manifest.txt" || fail "no dataExtractionRules"
grep -Eq "debuggable.*=(true|\(type 0x12\)0xffffffff)" "$tmp/manifest.txt" && fail "the APK is debuggable"
echo "backup off, extraction rules set, not debuggable"

echo "== native libraries (ELF segments 16 KB aligned)"
unzip -q "$apk" 'lib/*' -d "$tmp/x" 2>/dev/null || fail "no native libraries"
readelf="$(ls "$NDK_HOME"/toolchains/llvm/prebuilt/*/bin/llvm-readelf)"
for so in "$tmp"/x/lib/*/*.so; do
  bad="$("$readelf" -lW "$so" | awk '$1=="LOAD" && $NF!="0x4000" && $NF!="0x10000" {print $NF}' | head -1)"
  [ -z "$bad" ] || fail "$so has a LOAD segment aligned to $bad"
  echo "$(basename "$(dirname "$so")")/$(basename "$so"): LOAD aligned >= 16 KB"
  # The system's C library is shared: a copy of bionic linked into the library (a sysroot folder holding libc.a on
  # the link's search path) crashes at load, in its own getauxval. The C++ runtime is static (c++_static).
  needed="$("$readelf" -dW "$so" | sed -n 's/.*(NEEDED).*\[\(.*\)\]/\1/p' | tr '\n' ' ')"
  case " $needed " in
    *" libc.so "*) ;;
    *) fail "$so does not link libc.so dynamically (NEEDED: $needed): the C library was linked statically" ;;
  esac
  case " $needed " in
    *" libc++_shared.so "*) fail "$so needs libc++_shared.so: the C++ runtime is linked statically (c++_static)" ;;
  esac
  echo "$(basename "$(dirname "$so")")/$(basename "$so"): libc.so shared, C++ runtime static (NEEDED: $needed)"
done

echo "== smoke override"
# FLAG_SECURE follows the same feature: MainActivity asks the library (NativeBuild.allowsScreenshots), which only a
# smoke build answers yes. No marker, so no screenshot.
found=0
for so in "$tmp"/x/lib/*/*.so; do
  grep -aq "LATARIS-SMOKE-OVERRIDE" "$so" && found=1
done
if [ "$smoke" = "--smoke" ]; then
  [ "$found" = 1 ] || fail "the smoke build has no override"
  echo "smoke build: override present (test only)"
else
  [ "$found" = 0 ] || fail "a release build carries the smoke override"
  echo "release build: no smoke override"
fi
echo OK
