#!/usr/bin/env bash
# Build the Lataris APKs (arm64-v8a and x86_64), signed with the release key in keystore.properties
# (docs/ANDROID.md, "Release signing"). Without that file the script refuses, unless the build is a
# test build signed with the Android debug key: --debug-sign, or --smoke. Run through scripts/heavy.sh
# from the repository root:
#
#   scripts/heavy.sh apps/mobile/scripts/build-apk.sh [--debug-sign | --smoke <host:port,host:port> [regtest|devnet]]
#
# Output: apps/mobile/out/lataris-<abi>[-smoke].apk. --smoke builds the emulator test build: the
# `smoke` feature, the two regtest nodes it connects to (the light client needs two filter peers), screenshots allowed. Never ship such a build,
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
  "") ;;
  *) echo "build-apk.sh: unknown argument $1" >&2; exit 2 ;;
esac
# A release is signed with the release key only. A test build without it is signed with the debug key.
if [ ! -f "$here/../src-tauri/gen/android/keystore.properties" ]; then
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
