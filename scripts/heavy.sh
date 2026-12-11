#!/usr/bin/env bash
# Run one heavy job (a build, a test suite, an end-to-end run) at a time.
#
#   scripts/heavy.sh <command> [args…]          HEAVY_LABEL=<name> names the job for a memory watchdog
#
# Every job started through this script waits for the others on one lock file, so two builds never compete
# for the machine's memory. A machine can add a memory watchdog in `.heavy.local` at the repository root,
# a file of its own that git ignores; this script sources it when it exists. It may set:
#
#   LTR_HEAVY_LOCK=<path>        the lock file (default: ${XDG_RUNTIME_DIR:-/tmp}/lataris-heavy.lock)
#   LTR_MEMGUARD=<path>          a watchdog, run as: <path> $LTR_MEMGUARD_ARGS --label <label> -- <command…>
#   LTR_MEMGUARD_ARGS="<opts>"   the watchdog's own options, split on spaces
#
# Without `.heavy.local` there is no watchdog. A configured watchdog that is missing stops the job rather
# than run it unguarded; HEAVY_NO_MEMGUARD=1 runs without the watchdog anyway (CI sets it). Without
# flock(1), as on macOS, the command runs directly.
set -euo pipefail
# shellcheck source=scripts/env.sh
. "$(dirname "$0")/env.sh"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"

LTR_HEAVY_LOCK=""
LTR_MEMGUARD=""
LTR_MEMGUARD_ARGS=""
if [ -f "$ROOT/.heavy.local" ]; then
  # shellcheck source=/dev/null
  . "$ROOT/.heavy.local"
fi
LOCK="${LTR_HEAVY_LOCK:-${XDG_RUNTIME_DIR:-/tmp}/lataris-heavy.lock}"
LABEL="${HEAVY_LABEL:-lataris}"

# The ${a[@]+"${a[@]}"} form below keeps an empty array working under set -u in bash 3.2 (macOS).
guard=()
margs=()
if [ -n "$LTR_MEMGUARD" ] && [ "${HEAVY_NO_MEMGUARD:-}" != 1 ]; then
  if [ ! -x "$LTR_MEMGUARD" ]; then
    echo "heavy.sh: the watchdog set in .heavy.local is not executable: $LTR_MEMGUARD (fix it, or HEAVY_NO_MEMGUARD=1 to run without it)" >&2
    exit 2
  fi
  read -r -a margs <<<"$LTR_MEMGUARD_ARGS"
  guard=("$LTR_MEMGUARD" ${margs[@]+"${margs[@]}"} --label "$LABEL" --)
fi

# A job started from inside a heavy job already holds the lock (and its watchdog already watches the
# machine): it runs at once. Waiting for the lock here would wait for its own parent forever.
if [ "${LTR_HEAVY_HELD:-}" = "$LOCK" ]; then
  exec "$@"
fi
export LTR_HEAVY_HELD="$LOCK"

if command -v flock >/dev/null 2>&1; then
  exec flock "$LOCK" ${guard[@]+"${guard[@]}"} "$@"
fi
echo "heavy.sh: flock is not installed, so this job runs without waiting for others" >&2
exec ${guard[@]+"${guard[@]}"} "$@"
