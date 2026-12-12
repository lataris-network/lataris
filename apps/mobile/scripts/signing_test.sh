#!/usr/bin/env bash
# The APK signing rules (docs/ANDROID.md, "Release signing"; security review C, L5), with fake Android tools:
# - build-apk.sh refuses to build without the release key (keystore.properties) unless --debug-sign or --smoke;
# - check-apk.sh fails an APK signed with the Android debug key unless --debug-signed or --smoke.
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
  badging) for p in $FAKE_PERMS; do echo "uses-permission: name='$p'"; done ;;
  xmltree) echo "A: android:allowBackup(0x01010280)=false"; echo "A: android:dataExtractionRules(0x0101063e)=@0x7f150000" ;;
esac
EOF
chmod +x "$sdk2/build-tools/99.0.0/"*
biometric="android.permission.INTERNET android.permission.USE_BIOMETRIC android.permission.USE_FINGERPRINT"
out="$(FAKE_PERMS="$biometric" ANDROID_HOME="$sdk2" "$here/check-apk.sh" "$tmp/app.apk" 2>&1)" || true
grep -q "unexpected permission" <<<"$out" && fail "check-apk refused biometric unlock's normal permissions: $out"
grep -q "== native libraries" <<<"$out" || fail "check-apk stopped before the native libraries: $out"
out="$(FAKE_PERMS="android.permission.INTERNET android.permission.CAMERA" ANDROID_HOME="$sdk2" "$here/check-apk.sh" "$tmp/app.apk" 2>&1)" &&
  fail "check-apk passed a dangerous permission"
grep -q "unexpected permission android.permission.CAMERA" <<<"$out" || fail "check-apk did not name the dangerous permission: $out"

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
