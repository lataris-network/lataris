#!/usr/bin/env bash
# Build the Lataris APKs (arm64-v8a and x86_64), signed with the release key in keystore.properties
# (docs/ANDROID.md, "Release signing"). Without that file the script refuses, unless the build is a
# test build signed with the Android debug key (--debug-sign, or --smoke), or --unsigned: the release
# workflow's build, which has no key and leaves the APKs unsigned for a job of their own to sign
# (.github/workflows/release-android.yml). Run through scripts/heavy.sh from the repository root:
#
#   scripts/heavy.sh apps/mobile/scripts/build-apk.sh [--unsigned | --debug-sign | --signer-preview |
#     --smoke <host:port,host:port> [regtest|devnet]]
#
# --signer-preview builds the offline signer's preview (docs/ANDROID.md, "Signer preview"): the `signer-preview`
# feature, testnet only, the application id org.lataris.signerpreview, debug-signed. Never ship it.
#
# Output: apps/mobile/out/lataris-<abi>[-smoke|-unsigned|-signer-preview].apk. --smoke builds the emulator test build: the
# `smoke` feature, the two regtest nodes it connects to (two filter peers: filter mode; smoke.mjs --one-node starts one, for block mode), screenshots allowed. Never ship such a build,
# nor a --debug-sign one (scripts/check-apk.sh fails both unless told they are test builds).
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../../.." && pwd)"
# shellcheck source=env.sh
. "$here/env.sh"

features=()
suffix=""
targets=(--target aarch64 --target x86_64)
abis=(arm64 x86_64)
test_build=0
unsigned=0
# Only the arguments choose what is built: nothing a shell or a runner left set turns a build into a preview or a
# smoke build, or opens the web wallet's door to a phone (VITE_PHONE_SIGNER, for a computer's page only).
unset LATARIS_SIGNER_PREVIEW LATARIS_SMOKE VITE_PHONE_SIGNER
case "${1:-}" in
  --smoke)
    export LATARIS_SMOKE=1 LATARIS_SMOKE_PEER="${2:?--smoke needs host:port,host:port}" LATARIS_SMOKE_NETWORK="${3:-regtest}"
    features=(--features smoke)
    suffix="-smoke"
    targets=(--target x86_64)   # the emulator is x86_64
    abis=(x86_64)
    test_build=1
    ;;
  --debug-sign) test_build=1 ;;
  --signer-preview)
    export LATARIS_SIGNER_PREVIEW=1
    features=(--features signer-preview)
    suffix="-signer-preview"
    test_build=1
    # A preview is signed with the debug key; a machine that holds the release key builds none.
    if [ -f "$here/../src-tauri/gen/android/keystore.properties" ]; then
      echo "build-apk.sh: --signer-preview, but keystore.properties is there: a preview is never built beside the release key" >&2
      exit 1
    fi
    ;;
  --unsigned) unsigned=1 suffix="-unsigned" ;;
  "") ;;
  *) echo "build-apk.sh: unknown argument $1" >&2; exit 2 ;;
esac
# LATARIS_ONLY_X86_64=1 builds the x86_64 APK only (the emulator's; the rehearsal's smoke job, which has no use for arm64).
if [ "${LATARIS_ONLY_X86_64:-}" = 1 ]; then
  targets=(--target x86_64)
  abis=(x86_64)
fi
# A release is signed with the release key only. A test build without it is signed with the debug key; an
# --unsigned build with neither.
if [ "$unsigned" = 1 ]; then
  if [ -f "$here/../src-tauri/gen/android/keystore.properties" ]; then
    echo "build-apk.sh: --unsigned, but keystore.properties is there and Gradle would sign with it: remove it first" >&2
    exit 1
  fi
  unset LATARIS_DEBUG_SIGN
elif [ ! -f "$here/../src-tauri/gen/android/keystore.properties" ]; then
  if [ "$test_build" = 1 ]; then
    export LATARIS_DEBUG_SIGN=1
  else
    echo "build-apk.sh: no keystore.properties (the release key, docs/ANDROID.md \"Release signing\"): a release APK is never signed with the debug key. For a test build, pass --debug-sign." >&2
    exit 1
  fi
fi

# Gradle's daemon would stay resident (about 2 GB) after the job: stop it when the script ends, however it ends.
trap '(cd "$root/apps/mobile/src-tauri/gen/android" && ./gradlew --stop >/dev/null 2>&1) || true' EXIT

cd "$root"
pnpm --filter @ltr/wallet-web build
cd "$root/apps/mobile"
pnpm exec tauri android build --ci --apk --split-per-abi "${targets[@]}" "${features[@]}"

mkdir -p out
for abi in "${abis[@]}"; do
  src="$(ls src-tauri/gen/android/app/build/outputs/apk/"$abi"/release/*.apk | head -1)"
  cp "$src" "out/lataris-$abi$suffix.apk"
done
ls -l out
