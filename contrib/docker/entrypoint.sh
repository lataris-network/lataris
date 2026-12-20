#!/usr/bin/env bash
# The entry point of the release image (contrib/docker/Dockerfile, docs/DOCKER.md): it runs the command it is given.
#
# With LTR_EXPLORER=1 and the command `latarisd ...`, it runs the block explorer of the node beside it, in the
# same container: the Umbrel and Start9 apps (contrib/umbrel, contrib/start9) use that, as a page to open. The
# explorer reads the node's cookie from the shared data folder and listens on all addresses of the container
# (LTR_EXPLORER_BIND, port LTR_EXPLORER_PORT, the network's default: main 47335, testnet 47435); publish
# that port only to a machine you trust, the explorer's API has no login. When either program ends, the other
# is stopped and the container ends with the first one's status, so the container's restart policy applies to
# the pair. SIGTERM and SIGINT stop both.
#
# No mining program is started here, ever: the image holds no miner.
set -euo pipefail

explorer_on() {
  case "${LTR_EXPLORER:-0}" in 1 | true | yes | on) return 0 ;; *) return 1 ;; esac
}

if ! explorer_on || [ "${1:-}" != latarisd ]; then
  exec "$@"
fi
shift

node=0
explorer=0
stopping=0
stop() {
  stopping=1
  kill -TERM "$node" "$explorer" 2>/dev/null || true
}
trap stop TERM INT

latarisd "$@" &
node=$!
ltr-explorer --bind "${LTR_EXPLORER_BIND:-0.0.0.0}" --allow-public --max-connections-per-address=0 &
explorer=$!

# One of them ends, or a signal arrives (wait then returns above 128): stop what is left, collect both.
wait -n "$node" "$explorer" || true
stop
node_status=0
explorer_status=0
wait "$node" || node_status=$?
wait "$explorer" || explorer_status=$?

# A program that ended on our SIGTERM is a clean stop, not a failure.
if [ "$stopping" = 1 ]; then
  [ "$node_status" != 143 ] || node_status=0
  [ "$explorer_status" != 143 ] || explorer_status=0
fi
if [ "$node_status" != 0 ]; then
  exit "$node_status"
fi
exit "$explorer_status"
