#!/usr/bin/env bash
# Check a built APK against its app's rules (docs/ANDROID.md, "Security"; the app is the wallet, org.lataris.wallet, or
# Lataris Miner, org.lataris.miner, which badging names: each has its own permissions). Usage:
#   scripts/check-apk.sh <apk> [--smoke|--debug-signed|--signer-preview]
#     --smoke         the emulator test build, which must carry the override (debug-signed)
#     --debug-signed  a test build of the release code signed with the debug key (build-apk.sh --debug-sign)
#     --signer-preview  the offline signer's preview (build-apk.sh --signer-preview): debug-signed, the application id
#                     org.lataris.signerpreview, its name, and its marker in the library. No other mode takes it.
# Without any, the APK is a release: signed with the release key, never the Android debug key.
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
    --smoke | --debug-signed | --signer-preview) echo "signed with the Android debug key (a test build)" ;;
    *) fail "signed with the Android debug key: a release APK is signed with the release key (docs/ANDROID.md, \"Release signing\")" ;;
  esac
elif [ "$smoke" = "--signer-preview" ]; then
  fail "a signer preview is signed with the Android debug key, never another"
fi

echo "== alignment (zip, 16 KB)"
zipalign -c -P 16 -v 4 "$apk" | tail -2

echo "== manifest"
aapt2 dump badging "$apk" > "$tmp/badging.txt"
aapt2 dump xmltree --file AndroidManifest.xml "$apk" > "$tmp/manifest.txt"
pkg="$(sed -n "s/^package: name='\([^']*\)'.*/\1/p" "$tmp/badging.txt")"
case "$pkg" in
  org.lataris.wallet | org.lataris.miner)
    [ "$smoke" != "--signer-preview" ] || fail "unexpected package '$pkg': a signer preview is org.lataris.signerpreview"
    echo "package: $pkg" ;;
  org.lataris.signerpreview)
    [ "$smoke" = "--signer-preview" ] || fail "unexpected package '$pkg': a signer preview is never a release"
    grep -q "^application-label:'Lataris Signer Preview'" "$tmp/badging.txt" || fail "the preview does not carry its own name"
    echo "package: $pkg (test only)" ;;
  *) fail "unexpected package '$pkg'" ;;
esac
perms="$(grep -o "uses-permission: name='[^']*'" "$tmp/badging.txt" | sed "s/.*name='//;s/'//" | sort | tr '\n' ' ')"
echo "permissions: $perms"
for p in $perms; do
  case "$p" in
    android.permission.INTERNET|android.permission.ACCESS_NETWORK_STATE) ;;
    *.DYNAMIC_RECEIVER_NOT_EXPORTED_PERMISSION) ;;  # added by AndroidX for every app
    # Biometric unlock (androidx.biometric's manifest): normal permissions, granted at install, never asked for.
    # USE_FINGERPRINT is the one Android 8 and 8.1 use.
    android.permission.USE_BIOMETRIC|android.permission.USE_FINGERPRINT)
      [ "$pkg" != org.lataris.miner ] || fail "$pkg asks for $p: only the wallet unlocks by biometrics" ;;
    # The wallet's QR scanner (Send, Transfer): asked for when the scanner is first opened.
    android.permission.CAMERA)
      [ "$pkg" != org.lataris.miner ] || fail "$pkg asks for $p: only the wallet scans QR codes" ;;
    # Lataris Miner's foreground service (docs/ANDROID.md, "Lataris Miner"): the service and its type, the wake lock held
    # only while mining, and the notification; the boot, so mining the person left on goes on after a reboot; and
    # Android's question about battery optimisation ("Allow background use", offered, never required).
    android.permission.FOREGROUND_SERVICE|android.permission.FOREGROUND_SERVICE_SPECIAL_USE|android.permission.WAKE_LOCK|android.permission.POST_NOTIFICATIONS|android.permission.RECEIVE_BOOT_COMPLETED|android.permission.REQUEST_IGNORE_BATTERY_OPTIMIZATIONS)
      [ "$pkg" = org.lataris.miner ] || fail "$pkg asks for $p: only Lataris Miner runs a foreground service" ;;
    android.permission.ACCESS_LOCAL_NETWORK)         # the emulator smoke build's host loopback only
      [ "$smoke" = "--smoke" ] || fail "a release build asks for the local network" ;;
    *) fail "unexpected permission $p" ;;
  esac
done
grep -Eq "allowBackup.*=(false|\(type 0x12\)0x0)" "$tmp/manifest.txt" || fail "android:allowBackup is not false"
grep -q "dataExtractionRules" "$tmp/manifest.txt" || fail "no dataExtractionRules"
grep -Eq "debuggable.*=(true|\(type 0x12\)0xffffffff)" "$tmp/manifest.txt" && fail "the APK is debuggable"
echo "backup off, extraction rules set, not debuggable"
# The components, one line each: tag|name|exported|process|whether it listens for the boot or an update of the app.
components="$(awk '
  function out() { if (tag != "" || boot) printf "%s|%s|%s|%s|%d\n", tag, name, exported, process, boot }
  /E: (application|activity|activity-alias|service|receiver|provider)( |$)/ { out(); tag = $2; name = ""; exported = ""; process = ""; boot = 0; next }
  /android:name\(/ && name == "" && tag != "" { v = $0; sub(/.*android:name\([^)]*\)="/, "", v); sub(/".*/, "", v); name = v; next }
  /android:exported\(/ { exported = ($0 ~ /=(false|\(type 0x12\)0x0)/) ? "false" : "true" }
  /android:process\(/ { v = $0; sub(/.*android:process\([^)]*\)="/, "", v); sub(/".*/, "", v); process = v }
  /"android\.intent\.action\.(BOOT_COMPLETED|LOCKED_BOOT_COMPLETED|MY_PACKAGE_REPLACED)"/ { boot = 1 }
  END { out() }' "$tmp/manifest.txt")"
boot_listeners="$(awk -F'|' '$5 == 1 { printf "%s %s;", $1, $2 }' <<<"$components")"
if [ "$pkg" = org.lataris.miner ]; then
  # The miner, its private connection and its boot receiver live in the miner's own process (closing the window never
  # touches the miner), and none of them is reachable by another app. Only the boot receiver hears the boot.
  for c in MiningService MinerLink BootReceiver; do
    line="$(grep -E "^(service|receiver)\|org\.lataris\.miner\.$c\|" <<<"$components" || true)"
    [ -n "$line" ] || fail "Lataris Miner has no $c"
    [ "$(cut -d'|' -f3 <<<"$line")" = false ] || fail "Lataris Miner's $c is exported: it must be private to the app"
    [ "$(cut -d'|' -f4 <<<"$line")" = ":miner" ] || fail "Lataris Miner's $c is not in the miner's own process (:miner)"
  done
  [ "$boot_listeners" = "receiver org.lataris.miner.BootReceiver;" ] ||
    fail "Lataris Miner listens for the boot elsewhere than its private BootReceiver: $boot_listeners"
  grep -q "foregroundServiceType" "$tmp/manifest.txt" || fail "Lataris Miner's service has no foregroundServiceType"
  echo "miner: service, link and boot receiver private and in :miner, only the boot receiver hears the boot, the service has its foreground type"
else
  [ -z "$boot_listeners" ] || fail "$pkg listens for the boot: $boot_listeners"
fi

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

echo "== signer preview"
# The `signer-preview` feature offers the offline signer: only the preview may carry it.
found=0
for so in "$tmp"/x/lib/*/*.so; do
  grep -aq "LATARIS-SIGNER-PREVIEW" "$so" && found=1
done
if [ "$smoke" = "--signer-preview" ]; then
  [ "$found" = 1 ] || fail "the signer preview does not carry the preview's code"
  echo "signer preview: the signer is offered (test only)"
else
  [ "$found" = 0 ] || fail "a release build carries the signer preview"
  echo "release build: no signer preview"
fi
echo OK
