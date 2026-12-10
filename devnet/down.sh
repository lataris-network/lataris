#!/usr/bin/env bash
# Stop the devnet that up.sh started: each process by its recorded pid (SIGTERM, then SIGKILL
# after 30 s), the miner and services before the nodes. Data is kept unless --wipe is given.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
# shellcheck source=devnet/ports.sh
. devnet/ports.sh

wipe=0
for a in "$@"; do
  case "$a" in
    --wipe) wipe=1 ;;
    *) echo "down.sh: unknown argument $a" >&2; exit 2 ;;
  esac
done

stop() {
  local name="$1" f="$DEVNET_DIR/run/$1.pid" pid
  [ -f "$f" ] || return 0
  pid="$(cat "$f")"
  if kill -0 "$pid" 2>/dev/null; then
    kill -TERM "$pid"
    for _ in $(seq 120); do
      kill -0 "$pid" 2>/dev/null || break
      sleep 0.25
    done
    if kill -0 "$pid" 2>/dev/null; then
      echo "down.sh: $name (pid $pid) did not stop in 30 s; killing it" >&2
      kill -KILL "$pid"
    fi
    echo "stopped $name (pid $pid)"
  fi
  rm -f "$f"
}

for name in miner explorer alice bob node3 node2 node1; do stop "$name"; done
if [ "$wipe" = 1 ]; then
  case "$DEVNET_DIR" in
    "$ROOT"/devnet/data) rm -rf -- "$DEVNET_DIR"; echo "deleted $DEVNET_DIR" ;;
    *) echo "down.sh: --wipe deletes only devnet/data; delete $DEVNET_DIR yourself" >&2; exit 1 ;;
  esac
fi
