#!/usr/bin/env bash
# The APK signing rules (docs/ANDROID.md, "Release signing"; security review C, L5), with fake Android tools:
# - build-apk.sh refuses to build without the release key (keystore.properties) unless --debug-sign or --smoke;
# - check-apk.sh fails an APK signed with the Android debug key unless --debug-signed or --smoke;
# - check-apk.sh fails the offline signer's preview (its application id or its marker) unless --signer-preview;
# - sign-release.sh writes nothing unless the signature's certificate is the committed one and the APK passes.
# Runs in a second, without the SDK:  apps/mobile/scripts/signing_test.sh
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
failures=0
fail() {
  echo "FAIL: $*" >&2
  failures=$((failures + 1))
}

# Fake SDK: apksigner says the APK is signed with the debug key; zipalign stops the check right after.
sdk="$tmp/sdk"
mkdir -p "$sdk/build-tools/99.0.0"
cat >"$sdk/build-tools/99.0.0/apksigner" <<'EOF'
#!/usr/bin/env bash
echo "Verifies"
echo "Signer #1 certificate DN: C=US, O=Android, CN=Android Debug"
echo "Signer #1 certificate SHA-256 digest: 00"
EOF
cat >"$sdk/build-tools/99.0.0/zipalign" <<'EOF'
#!/usr/bin/env bash
echo "FAKE-ZIPALIGN-REACHED" >&2
exit 3
EOF
chmod +x "$sdk/build-tools/99.0.0/"*
touch "$tmp/app.apk"

out="$(ANDROID_HOME="$sdk" "$here/check-apk.sh" "$tmp/app.apk" 2>&1)" && fail "check-apk passed a debug-signed APK"
grep -q "debug key" <<<"$out" || fail "check-apk did not name the debug key: $out"
grep -q "FAKE-ZIPALIGN-REACHED" <<<"$out" && fail "check-apk went on past a debug-signed APK"

for flag in --debug-signed --smoke; do
  out="$(ANDROID_HOME="$sdk" "$here/check-apk.sh" "$tmp/app.apk" "$flag" 2>&1)" || true
  grep -q "FAKE-ZIPALIGN-REACHED" <<<"$out" || fail "check-apk $flag stopped at the signature: $out"
done

# Permissions (docs/ANDROID.md, "Security"): biometric unlock's normal permissions (androidx.biometric's manifest:
# USE_BIOMETRIC, and USE_FINGERPRINT for Android 8) pass; a dangerous one still fails. A release-signed fake APK
# whose manifest is otherwise right; the check then stops at its (missing) native libraries.
sdk2="$tmp/sdk2"
mkdir -p "$sdk2/build-tools/99.0.0"
cat >"$sdk2/build-tools/99.0.0/apksigner" <<'EOF'
#!/usr/bin/env bash
echo "Verifies"
echo "Signer #1 certificate DN: CN=Lataris release"
EOF
cat >"$sdk2/build-tools/99.0.0/zipalign" <<'EOF'
#!/usr/bin/env bash
echo "Verification successful"
EOF
cat >"$sdk2/build-tools/99.0.0/aapt2" <<'EOF'
#!/usr/bin/env bash
case "$2" in
  badging) echo "package: name='${FAKE_PKG:-org.lataris.wallet}' versionCode='1001' versionName='0.1.1'"; echo "application-label:'${FAKE_LABEL:-Lataris}'"; for p in $FAKE_PERMS; do echo "uses-permission: name='$p'"; done ;;
  xmltree)
    echo "  E: uses-permission (line=3)"; echo "    A: android:name(0x01010003)=\"android.permission.RECEIVE_BOOT_COMPLETED\""
    echo "  E: application (line=9)"; echo "    A: android:allowBackup(0x01010280)=false"; echo "    A: android:dataExtractionRules(0x0101063e)=@0x7f150000"
    echo "    E: activity (line=20)"; echo "      A: android:name(0x01010003)=\"org.lataris.miner.MainActivity\""; echo "      A: android:exported(0x01010010)=true"
    [ "${FAKE_BOOT:-}" != activity ] || { echo "      E: intent-filter (line=25)"; echo "        E: action (line=26)"; echo "          A: android:name(0x01010003)=\"android.intent.action.BOOT_COMPLETED\""; }
    if [ "${FAKE_PKG:-}" = org.lataris.miner ]; then
      for c in MiningService MinerLink; do
        echo "    E: service (line=30)"; echo "      A: android:name(0x01010003)=\"org.lataris.miner.$c\""; echo "      A: android:exported(0x01010010)=false"
        echo "      A: android:process(0x01010011)=\":miner\" (Raw: \":miner\")"
        [ "$c" != MiningService ] || echo "      A: android:foregroundServiceType(0x01010599)=0x40000000"
      done
      echo "    E: receiver (line=40)"; echo "      A: android:name(0x01010003)=\"org.lataris.miner.BootReceiver\""
      echo "      A: android:exported(0x01010010)=${FAKE_RECEIVER_EXPORTED:-false}"; echo "      A: android:process(0x01010011)=\"${FAKE_RECEIVER_PROCESS:-:miner}\""
      echo "      E: intent-filter (line=44)"; echo "        E: action (line=45)"; echo "          A: android:name(0x01010003)=\"android.intent.action.BOOT_COMPLETED\""
      echo "        E: action (line=46)"; echo "          A: android:name(0x01010003)=\"android.intent.action.MY_PACKAGE_REPLACED\""
    fi ;;
esac
EOF
chmod +x "$sdk2/build-tools/99.0.0/"*
biometric="android.permission.INTERNET android.permission.USE_BIOMETRIC android.permission.USE_FINGERPRINT"
out="$(FAKE_PERMS="$biometric" ANDROID_HOME="$sdk2" "$here/check-apk.sh" "$tmp/app.apk" 2>&1)" || true
grep -q "unexpected permission" <<<"$out" && fail "check-apk refused biometric unlock's normal permissions: $out"
grep -q "== native libraries" <<<"$out" || fail "check-apk stopped before the native libraries: $out"
out="$(FAKE_PERMS="android.permission.INTERNET android.permission.ACCESS_FINE_LOCATION" ANDROID_HOME="$sdk2" "$here/check-apk.sh" "$tmp/app.apk" 2>&1)" &&
  fail "check-apk passed a dangerous permission"
grep -q "unexpected permission android.permission.ACCESS_FINE_LOCATION" <<<"$out" || fail "check-apk did not name the dangerous permission: $out"
# The camera is the wallet's (its QR scanner) and nobody else's.
out="$(FAKE_PERMS="android.permission.INTERNET android.permission.CAMERA" ANDROID_HOME="$sdk2" "$here/check-apk.sh" "$tmp/app.apk" 2>&1)" || true
grep -q "unexpected permission\|only the wallet scans" <<<"$out" && fail "check-apk refused the wallet its camera: $out"
grep -q "== native libraries" <<<"$out" || fail "check-apk stopped before the native libraries with the camera: $out"

# Lataris Miner (org.lataris.miner) has its own permissions: the foreground service, the wake lock, the notification,
# the boot and the question about battery optimisation, no biometrics; the wallet has none of them.
miner="android.permission.INTERNET android.permission.FOREGROUND_SERVICE android.permission.FOREGROUND_SERVICE_SPECIAL_USE android.permission.WAKE_LOCK android.permission.POST_NOTIFICATIONS android.permission.RECEIVE_BOOT_COMPLETED android.permission.REQUEST_IGNORE_BATTERY_OPTIMIZATIONS"
out="$(FAKE_PKG=org.lataris.miner FAKE_PERMS="$miner" ANDROID_HOME="$sdk2" "$here/check-apk.sh" "$tmp/app.apk" 2>&1)" || true
grep -q "== native libraries" <<<"$out" || fail "check-apk refused the miner's own permissions: $out"
out="$(FAKE_PERMS="$miner" ANDROID_HOME="$sdk2" "$here/check-apk.sh" "$tmp/app.apk" 2>&1)" && fail "check-apk let the wallet have a foreground service"
grep -q "only Lataris Miner runs a foreground service" <<<"$out" || fail "check-apk did not say why: $out"
out="$(FAKE_PKG=org.lataris.miner FAKE_PERMS="$miner android.permission.CAMERA" ANDROID_HOME="$sdk2" "$here/check-apk.sh" "$tmp/app.apk" 2>&1)" && fail "check-apk let the miner have the camera"
grep -q "only the wallet scans QR codes" <<<"$out" || fail "check-apk did not say why the miner has no camera: $out"
out="$(FAKE_PKG=org.lataris.miner FAKE_PERMS="$miner android.permission.USE_BIOMETRIC" ANDROID_HOME="$sdk2" "$here/check-apk.sh" "$tmp/app.apk" 2>&1)" && fail "check-apk let the miner unlock by biometrics"
for p in android.permission.RECEIVE_BOOT_COMPLETED android.permission.REQUEST_IGNORE_BATTERY_OPTIMIZATIONS; do
  out="$(FAKE_PERMS="android.permission.INTERNET $p" ANDROID_HOME="$sdk2" "$here/check-apk.sh" "$tmp/app.apk" 2>&1)" && fail "check-apk let the wallet have $p"
  grep -q "asks for $p: only Lataris Miner" <<<"$out" || fail "check-apk did not refuse the wallet $p: $out"
done
# Only the miner's private boot receiver, in the miner's own process, hears the boot; the wallet never does.
out="$(FAKE_PKG=org.lataris.miner FAKE_BOOT=activity FAKE_PERMS="$miner" ANDROID_HOME="$sdk2" "$here/check-apk.sh" "$tmp/app.apk" 2>&1)" && fail "check-apk passed a miner whose activity listens for the boot"
grep -q "listens for the boot elsewhere" <<<"$out" || fail "check-apk did not name the boot listener: $out"
out="$(FAKE_PKG=org.lataris.miner FAKE_RECEIVER_EXPORTED=true FAKE_PERMS="$miner" ANDROID_HOME="$sdk2" "$here/check-apk.sh" "$tmp/app.apk" 2>&1)" && fail "check-apk passed an exported boot receiver"
grep -q "BootReceiver is exported" <<<"$out" || fail "check-apk did not name the exported receiver: $out"
out="$(FAKE_PKG=org.lataris.miner FAKE_RECEIVER_PROCESS=:other FAKE_PERMS="$miner" ANDROID_HOME="$sdk2" "$here/check-apk.sh" "$tmp/app.apk" 2>&1)" && fail "check-apk passed a boot receiver outside :miner"
grep -q "BootReceiver is not in the miner's own process" <<<"$out" || fail "check-apk did not name the process: $out"
out="$(FAKE_BOOT=activity FAKE_PERMS="android.permission.INTERNET" ANDROID_HOME="$sdk2" "$here/check-apk.sh" "$tmp/app.apk" 2>&1)" && fail "check-apk passed a wallet that listens for the boot"
grep -q "org.lataris.wallet listens for the boot" <<<"$out" || fail "check-apk did not name the wallet's boot listener: $out"
out="$(FAKE_PKG=org.example.other FAKE_PERMS="$miner" ANDROID_HOME="$sdk2" "$here/check-apk.sh" "$tmp/app.apk" 2>&1)" && fail "check-apk passed an unknown package"

# The signer preview (build-apk.sh --signer-preview) is never a release. A whole fake APK, with a native library, so
# the check runs to its end: a release passes; the preview's application id, or its marker in the library, fails a
# release even when the release key signed it; the preview's own mode takes a debug-signed preview and nothing else.
ndk="$tmp/ndk"
mkdir -p "$ndk/toolchains/llvm/prebuilt/fake/bin"
cat >"$ndk/toolchains/llvm/prebuilt/fake/bin/llvm-readelf" <<'EOF'
#!/usr/bin/env bash
case "$1" in
  -lW) echo "  LOAD 0x0 0x0 0x0 0x1 0x1 R E 0x4000" ;;
  -dW) echo " 0x1 (NEEDED) Shared library: [libc.so]" ;;
esac
EOF
chmod +x "$ndk/toolchains/llvm/prebuilt/fake/bin/llvm-readelf"
apk_with() { # <file> <text in the library>
  rm -rf "$tmp/apkdir"
  mkdir -p "$tmp/apkdir/lib/arm64-v8a"
  printf '%s' "$2" >"$tmp/apkdir/lib/arm64-v8a/libfake.so"
  (cd "$tmp/apkdir" && python3 -I -c 'import sys, zipfile; zipfile.ZipFile(sys.argv[1], "w").write("lib/arm64-v8a/libfake.so")' "$1")
}
apk_with "$tmp/plain.apk" "an ordinary library"
apk_with "$tmp/preview.apk" "LATARIS-SIGNER-PREVIEW: testnet only"
# The same fake tools, but signed with the debug key.
sdk4="$tmp/sdk4"
cp -r "$sdk2" "$sdk4"
cp "$sdk/build-tools/99.0.0/apksigner" "$sdk4/build-tools/99.0.0/apksigner"
check() { # <sdk> <package> <apk> [mode]
  FAKE_PKG="$2" FAKE_LABEL="${FAKE_LABEL:-Lataris Signer Preview}" \
    FAKE_PERMS="android.permission.INTERNET android.permission.CAMERA android.permission.USE_BIOMETRIC" \
    ANDROID_HOME="$1" NDK_HOME="$ndk" "$here/check-apk.sh" "$3" ${4+"$4"} 2>&1
}
out="$(check "$sdk2" org.lataris.wallet "$tmp/plain.apk")" || fail "check-apk refused an ordinary release: $out"
out="$(check "$sdk2" org.lataris.signerpreview "$tmp/preview.apk")" && fail "check-apk passed a signer preview as a release"
grep -q "a signer preview is never a release" <<<"$out" || fail "check-apk did not name the preview's id: $out"
out="$(check "$sdk2" org.lataris.wallet "$tmp/preview.apk")" && fail "check-apk passed a release that offers the signer"
grep -q "a release build carries the signer preview" <<<"$out" || fail "check-apk did not name the preview's marker: $out"
out="$(check "$sdk4" org.lataris.signerpreview "$tmp/preview.apk")" && fail "check-apk passed a debug-signed preview as a release"
for flag in --debug-signed --smoke; do
  out="$(check "$sdk4" org.lataris.signerpreview "$tmp/preview.apk" "$flag")" && fail "check-apk $flag passed a signer preview"
done
out="$(check "$sdk4" org.lataris.signerpreview "$tmp/preview.apk" --signer-preview)" || fail "check-apk refused the preview: $out"
out="$(check "$sdk2" org.lataris.signerpreview "$tmp/preview.apk" --signer-preview)" && fail "check-apk passed a preview the debug key did not sign"
out="$(check "$sdk4" org.lataris.wallet "$tmp/preview.apk" --signer-preview)" && fail "check-apk passed a preview under the wallet's id"
out="$(check "$sdk4" org.lataris.signerpreview "$tmp/plain.apk" --signer-preview)" && fail "check-apk passed a preview without the signer"
out="$(FAKE_LABEL=Lataris check "$sdk4" org.lataris.signerpreview "$tmp/preview.apk" --signer-preview)" && fail "check-apk passed a preview under the wallet's name"

# sign-release.sh (the release machine's signing): a signature whose certificate is not the one
# contrib/android-release-cert.sha256 names writes nothing to --out; the right certificate goes on to the APK
# checks; a password file others can read is refused before anything is signed. Fake tools: zipalign and
# apksigner copy the APK, apksigner verify prints the digest in $FAKE_DIGEST, keytool opens anything.
sdk3="$tmp/sdk3" jdk3="$tmp/jdk3"
mkdir -p "$sdk3/build-tools/99.0.0" "$jdk3/bin" "$tmp/unsigned"
cat >"$sdk3/build-tools/99.0.0/zipalign" <<'EOF'
#!/usr/bin/env bash
[ "$1" = -c ] && exit 0
cp "${@: -2:1}" "${@: -1}"
EOF
cat >"$sdk3/build-tools/99.0.0/apksigner" <<'EOF'
#!/usr/bin/env bash
case "$1" in
  sign)
    while [ $# -gt 1 ]; do
      [ "$1" = --out ] && out="$2"
      shift
    done
    cp "$1" "$out"
    ;;
  verify)
    echo "Signer #1 certificate DN: CN=Lataris"
    echo "${FAKE_SIGNER:-Signer #1} certificate SHA-256 digest: $FAKE_DIGEST"
    ;;
esac
EOF
cat >"$sdk3/build-tools/99.0.0/aapt2" <<'EOF'
#!/usr/bin/env bash
echo "FAKE-AAPT2-REACHED" >&2
exit 3
EOF
printf '#!/usr/bin/env bash\nexit 0\n' >"$jdk3/bin/keytool"
chmod +x "$sdk3/build-tools/99.0.0/"* "$jdk3/bin/keytool"
version="$(sed -n 's/^version = "\(.*\)"/\1/p' "$here/../../../Cargo.toml" | head -1)"
touch "$tmp/unsigned/lataris-$version-arm64-unsigned.apk" "$tmp/unsigned/lataris-$version-x86_64-unsigned.apk"
(umask 077; touch "$tmp/release.jks"; echo "not a real password" >"$tmp/pass")
committed="$(grep -v '^#' "$here/../../../contrib/android-release-cert.sha256" | tr -d ' \t\r' | grep . || true)"
other="$(printf '%064d' 0)"
sign() {
  FAKE_DIGEST="$1" ANDROID_HOME="$sdk3" JAVA_HOME="$jdk3" "$here/sign-release.sh" --unsigned "$tmp/unsigned" \
    --out "$2" --keystore "$tmp/release.jks" --store-pass-file "$3" 2>&1
}
if [ -z "$committed" ]; then
  out="$(sign "$other" "$tmp/signed0" "$tmp/pass")" && fail "sign-release signed without a committed certificate"
  grep -q "holds no certificate digest" <<<"$out" || fail "sign-release did not say the certificate is missing: $out"
else
  out="$(sign "$other" "$tmp/signed1" "$tmp/pass")" && fail "sign-release passed another certificate"
  grep -q "are not the one contrib/android-release-cert.sha256 names" <<<"$out" || fail "sign-release did not name the certificate: $out"
  [ -z "$(ls -A "$tmp/signed1" 2>/dev/null)" ] || fail "sign-release wrote files for another certificate"
  out="$(sign "$committed" "$tmp/signed2" "$tmp/pass")" && fail "sign-release passed an APK check-apk.sh fails"
  grep -q "FAKE-AAPT2-REACHED" <<<"$out" || fail "sign-release did not run check-apk.sh on the signed APK: $out"
  [ -z "$(ls -A "$tmp/signed2" 2>/dev/null)" ] || fail "sign-release wrote files although check-apk.sh failed"
  # Lataris Miner's APKs are signed with the wallet's, both abis or none.
  touch "$tmp/unsigned/lataris-miner-$version-arm64-unsigned.apk"
  out="$(sign "$committed" "$tmp/signed6" "$tmp/pass")" && fail "sign-release took a miner release with one APK missing"
  grep -q "no lataris-miner-$version-x86_64-unsigned.apk" <<<"$out" || fail "sign-release did not name the missing miner APK: $out"
  rm "$tmp/unsigned/lataris-miner-$version-arm64-unsigned.apk"
  # apksigner 37 names the signer by signature scheme, one line each: the same certificate twice is one signer.
  out="$(FAKE_SIGNER="V3.0 Signer:" sign "$committed" "$tmp/signed4" "$tmp/pass")" || true
  grep -q "FAKE-AAPT2-REACHED" <<<"$out" || fail "sign-release did not read apksigner 37's certificate line: $out"
  out="$(FAKE_SIGNER="V3.0 Signer:" sign "$other" "$tmp/signed5" "$tmp/pass")" && fail "sign-release passed another certificate (apksigner 37's line)"
  grep -q "are not the one contrib/android-release-cert.sha256 names" <<<"$out" || fail "sign-release did not name the certificate (apksigner 37's line): $out"
fi
cp "$tmp/pass" "$tmp/pass-open" && chmod 644 "$tmp/pass-open"
out="$(sign "$other" "$tmp/signed3" "$tmp/pass-open")" && fail "sign-release took a password file others can read"
grep -q "readable by others" <<<"$out" || fail "sign-release did not refuse the open password file: $out"

# Fake pnpm: records that the build started and with which signing switch.
bin="$tmp/bin"
mkdir -p "$bin"
cat >"$bin/pnpm" <<EOF
#!/usr/bin/env bash
echo "debug_sign=\${LATARIS_DEBUG_SIGN:-0}" >>"$tmp/pnpm.log"
exit 7
EOF
chmod +x "$bin/pnpm"
keystore="$here/../src-tauri/gen/android/keystore.properties"
if [ -f "$keystore" ]; then
  echo "skip: this machine has keystore.properties (the build-apk.sh refusal is not tested here)"
else
  out="$(PATH="$bin:$PATH" "$here/build-apk.sh" 2>&1)" && fail "build-apk built without the release key"
  [ -f "$tmp/pnpm.log" ] && fail "build-apk started a build without the release key"
  grep -q "keystore.properties" <<<"$out" || fail "build-apk did not say what is missing: $out"
  PATH="$bin:$PATH" "$here/build-apk.sh" --debug-sign >/dev/null 2>&1 || true
  grep -q "debug_sign=1" "$tmp/pnpm.log" 2>/dev/null || fail "build-apk --debug-sign did not sign with the debug key"
fi

if [ "$failures" -gt 0 ]; then
  echo "$failures failure(s)" >&2
  exit 1
fi
echo OK
