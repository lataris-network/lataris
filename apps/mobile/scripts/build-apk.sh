#!/usr/bin/env bash
# Build the Lataris APKs (arm64-v8a and x86_64), signed with the DEBUG key unless keystore.properties
# holds a release key (docs/ANDROID.md, "Release signing"). Run through scripts/heavy.sh from the
# repository root:
#
#   scripts/heavy.sh apps/mobile/scripts/build-apk.sh [--smoke <host:port,host:port> [regtest|devnet]]
#
# Output: apps/mobile/out/lataris-<abi>[-smoke].apk. --smoke builds the emulator test build: the
# `smoke` feature, the two regtest nodes it connects to (the light client needs two filter peers), screenshots allowed. Never ship such a build.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../../.." && pwd)"
# shellcheck source=env.sh
. "$here/env.sh"

features=()
suffix=""
targets=(--target aarch64 --target x86_64)
abis=(arm64 x86_64)
if [ "${1:-}" = "--smoke" ]; then
  export LATARIS_SMOKE=1 LATARIS_SMOKE_PEER="${2:?--smoke needs host:port,host:port}" LATARIS_SMOKE_NETWORK="${3:-regtest}"
  features=(--features smoke)
  suffix="-smoke"
  targets=(--target x86_64)   # the emulator is x86_64
  abis=(x86_64)
fi
# Without a keystore.properties the release APK would be unsigned: sign with the debug key.
[ -f "$here/../src-tauri/gen/android/keystore.properties" ] || export LATARIS_DEBUG_SIGN=1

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
