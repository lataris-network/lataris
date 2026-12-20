#!/usr/bin/env bash
# Run a build command, and run it again when it failed because a download server refused: Maven Central and
# Gradle's plugin portal answer "429 Too Many Requests" to a runner's address now and then, and an APK build that
# meets it fails in its first seconds, before anything is compiled.
#
#   apps/mobile/scripts/retry-downloads.sh <command> [arguments...]
#
# Any other failure is returned at once, as the command gave it. At most four runs, with a growing wait.
set -uo pipefail
log="$(mktemp)"
trap 'rm -f "$log"' EXIT
for attempt in 1 2 3 4; do
  "$@" 2>&1 | tee "$log"
  status=${PIPESTATUS[0]}
  [ "$status" -eq 0 ] && exit 0
  if [ "$attempt" -eq 4 ] || ! grep -qE "Too Many Requests|status code 429|Could not GET 'https://" "$log"; then
    exit "$status"
  fi
  echo "retry-downloads.sh: a download server refused (run $attempt of 4); waiting $((attempt * 45)) s, then running again" >&2
  sleep $((attempt * 45))
done
