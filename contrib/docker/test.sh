#!/usr/bin/env bash
# Test the node image (docs/DOCKER.md, "Building and testing it"). It runs the image on regtest, with the options the compose
# file sets (read-only root file system, no capability, no-new-privileges), and checks that it:
#   - carries the labels, the user 10001:10001, one volume, one exposed port (47333), a health check, and no miner
#   - starts and answers lataris-cli getblockchaininfo from inside, and is reported healthy
#   - runs as uid 10001 and writes its data into the volume, with only the peer-to-peer port open to the network
#     and the RPC on loopback; publishes nothing; and does not mine (no miner program, no new block)
#   - keeps its chain across a restart, and stops on SIGTERM well inside the grace period, with exit status 0
#   - works as another user id on a folder of the host (the user running the test; Umbrel gives an app 1000:1000)
#   - opens the RPC inside the container only when asked (--rpcbind, --allow-nonloopback-rpc), publishing nothing
#   - runs the block explorer beside the node with LTR_EXPLORER=1, stops both on SIGTERM, and ends the pair when
#     either one is killed
#
#   contrib/docker/test.sh IMAGE          IMAGE is in the local cache (the test never pulls one)
#
# It starts its own containers and volumes, named ltr-img-test-<pid>-*, and removes them at the end. Docker only.
# Memory: each node holds a 256 MiB proof-of-work cache (one cache here) beside the node itself; a container is
# limited to 1 GiB.
set -euo pipefail

image="${1:?usage: contrib/docker/test.sh IMAGE}"
docker image inspect "$image" >/dev/null 2>&1 || { echo "test.sh: $image is not in the local cache (build it with contrib/docker/build.sh; this test never pulls)" >&2; exit 2; }
prefix="ltr-img-test-$$"
grace=30            # the grace period the stop tests give the container, seconds
stop_within=15      # a stop must be done in less than this
# A regtest address (hrp rlt, version 1, a 32-byte program of 0x11 bytes): valid, and no key's: nothing can spend it.
addr="rlt1pzyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zygs8vtd8t"
pass=0
fail=0
containers=()
volumes=()
dirs=()

ok() { pass=$((pass + 1)); echo "ok    $*"; }
bad() { fail=$((fail + 1)); echo "FAIL  $*" >&2; }
check() { # check DESCRIPTION CONDITION-COMMAND...
  local what="$1"; shift
  if "$@" >/dev/null 2>&1; then ok "$what"; else bad "$what"; fi
}
expect_eq() { # expect_eq DESCRIPTION ACTUAL EXPECTED
  if [ "$2" = "$3" ]; then ok "$1 ($2)"; else bad "$1: got '$2', expected '$3'"; fi
}

cleanup() {
  local c v d
  for c in ${containers[@]+"${containers[@]}"}; do docker rm -f -v "$c" >/dev/null 2>&1 || true; done
  for v in ${volumes[@]+"${volumes[@]}"}; do docker volume rm -f "$v" >/dev/null 2>&1 || true; done
  for d in ${dirs[@]+"${dirs[@]}"}; do rm -rf "$d" 2>/dev/null || true; done
}
trap cleanup EXIT
trap 'echo "test.sh: stopped at line $LINENO: $BASH_COMMAND" >&2' ERR

# start NAME [docker run options...] [-- COMMAND...]: a detached regtest node of the image.
start() {
  local name="$1"; shift
  local opts=() cmd=()
  while [ $# -gt 0 ]; do
    if [ "$1" = -- ]; then shift; cmd=("$@"); break; fi
    opts+=("$1"); shift
  done
  containers+=("$name")
  docker run -d --pull never --name "$name" \
    --read-only --tmpfs /tmp --cap-drop ALL --security-opt no-new-privileges:true \
    --memory 1g --memory-swap 1g --stop-timeout "$grace" \
    --health-interval 3s --health-timeout 10s --health-start-period 120s \
    -e LTR_NETWORK=regtest -e LTR_RANDOMXCACHES=1 \
    ${opts[@]+"${opts[@]}"} "$image" ${cmd[@]+"${cmd[@]}"} >/dev/null
}
cli() { local c="$1"; shift; docker exec "$c" lataris-cli --rpcwait 60 "$@"; }
status_of() { docker inspect -f '{{.State.Health.Status}}' "$1"; }
wait_healthy() { # wait_healthy NAME: up to 150 seconds
  local i
  for i in $(seq 1 150); do
    [ "$(status_of "$1")" != healthy ] || return 0
    [ "$(docker inspect -f '{{.State.Running}}' "$1")" = true ] || return 1
    sleep 1
  done
  return 1
}
# listeners NAME: the TCP sockets in LISTEN state, as `<any|loopback|other>:<port>` lines.
listeners() {
  docker exec "$1" cat /proc/net/tcp /proc/net/tcp6 | awk '$4 == "0A" { print $2 }' | while IFS= read -r l; do
    local host="${l%%:*}" port=$((16#${l##*:})) kind=other
    case "$host" in
      00000000 | 00000000000000000000000000000000) kind=any ;;
      0100007F | 00000000000000000000000001000000) kind=loopback ;;
    esac
    echo "$kind:$port"
  done | LC_ALL=C sort -u
}
# stop_timed NAME: docker stop (SIGTERM, then SIGKILL after the grace period); prints the milliseconds it took.
stop_timed() {
  local t0 t1
  t0="$(date +%s%N)"
  docker stop "$1" >/dev/null
  t1="$(date +%s%N)"
  echo $(((t1 - t0) / 1000000))
}
exit_code() { docker inspect -f '{{.State.ExitCode}}' "$1"; }
# stop_and_check NAME [WHAT]: stop it as Docker does, and check it was quick and left with status 0.
stop_and_check() {
  local ms
  ms="$(stop_timed "$1")"
  if [ "$ms" -lt $((stop_within * 1000)) ]; then ok "${2:-stopped} on SIGTERM in $ms ms (grace period ${grace} s)"; else bad "${2:-stopping} took $ms ms (grace period ${grace} s)"; fi
  expect_eq "exit status after SIGTERM" "$(exit_code "$1")" "0"
}
# http_get NAME PORT PATH: the response of a GET from inside the container (bash's /dev/tcp; the image has no curl).
http_get() {
  docker exec "$1" bash -c 'exec 3<>/dev/tcp/127.0.0.1/"$1"; printf "GET %s HTTP/1.0\r\nHost: localhost\r\n\r\n" "$2" >&3; cat <&3' _ "$2" "$3"
}

echo "== the image's metadata"
label() { docker image inspect -f "{{index .Config.Labels \"$1\"}}" "$image"; }
expect_eq "user" "$(docker image inspect -f '{{.Config.User}}' "$image")" "10001:10001"
expect_eq "architecture" "$(docker image inspect -f '{{.Architecture}}' "$image")" "amd64"
expect_eq "exposed ports" "$(docker image inspect -f '{{range $p, $_ := .Config.ExposedPorts}}{{$p}} {{end}}' "$image" | xargs)" "47333/tcp"
expect_eq "volumes" "$(docker image inspect -f '{{range $v, $_ := .Config.Volumes}}{{$v}} {{end}}' "$image" | xargs)" "/data"
expect_eq "stop signal" "$(docker image inspect -f '{{.Config.StopSignal}}' "$image")" "SIGTERM"
expect_eq "health check" "$(docker image inspect -f '{{join .Config.Healthcheck.Test " "}}' "$image")" "CMD lataris-cli getblockcount"
expect_eq "default command" "$(docker image inspect -f '{{join .Config.Cmd " "}}' "$image")" "latarisd"
expect_eq "licence label" "$(label org.opencontainers.image.licenses)" "MIT"
expect_eq "source label" "$(label org.opencontainers.image.source)" "https://github.com/lataris-network/lataris"
check "version label is a version" bash -c '[[ "$1" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]' _ "$(label org.opencontainers.image.version)"
check "revision label is a commit" bash -c '[[ "$1" =~ ^[0-9a-f]{40}$ ]]' _ "$(label org.opencontainers.image.revision)"
check "created label is a date" bash -c '[[ "$1" =~ ^[0-9]{4}-[0-9]{2}-[0-9]{2}T ]]' _ "$(label org.opencontainers.image.created)"
check "patch label is a number" bash -c '[[ "$1" =~ ^[0-9]+$ ]]' _ "$(label network.lataris.release.patch)"
expect_eq "RPC is not opened by the image" "$(docker image inspect -f '{{range .Config.Env}}{{println .}}{{end}}' "$image" | grep -c '^LTR_RPCBIND=' || true)" "0"
programs="$(docker run --rm --pull never --entrypoint ls "$image" /usr/local/bin | xargs)"
expect_eq "programs" "$programs" "lataris-cli lataris-entrypoint latarisd ltr-explorer ltr-wallet-cli ltr-walletd"
check "no miner in the image" bash -c '! docker run --rm --pull never --entrypoint sh "$1" -c "command -v ltr-miner || command -v ltr-pool || command -v ltr-faucet || command -v ltr-maker"' _ "$image"
check "the programs are the release's (PROGRAMS.sha256)" docker run --rm --pull never --entrypoint sha256sum "$image" --check --strict --quiet /usr/share/lataris/PROGRAMS.sha256
check "RELEASE.txt and the signed sums are in the image" docker run --rm --pull never --entrypoint sh "$image" -c 'test -s /usr/share/lataris/release/RELEASE.txt && test -s /usr/share/lataris/release/SHA256SUMS && ls /usr/share/lataris/release/SHA256SUMS.*.sig'

echo "== a node on regtest: answers, runs as 10001, writes its data into the volume"
vol="$prefix-data"
volumes+=("$vol")
docker volume create "$vol" >/dev/null
node="$prefix-node"
start "$node" -v "$vol:/data"
if wait_healthy "$node"; then ok "reported healthy by the image's health check"; else bad "not healthy in 150 s"; docker logs "$node" 2>&1 | tail -20 >&2; fi
chain="$(cli "$node" getblockchaininfo 2>&1 || true)"
check "lataris-cli getblockchaininfo answers from inside" grep -q '"chain": "regtest"' <<<"$chain"
check "the chain starts at height 0" grep -Eq '"blocks": 0([^0-9]|$)' <<<"$chain"
expect_eq "uid of the node process" "$(docker exec "$node" awk '/^Uid:/ { print $2 }' /proc/1/status)" "10001"
expect_eq "gid of the node process" "$(docker exec "$node" awk '/^Gid:/ { print $2 }' /proc/1/status)" "10001"
expect_eq "PID 1 is the node" "$(docker exec "$node" cat /proc/1/comm)" "latarisd"
expect_eq "published ports" "$(docker port "$node" | wc -l)" "0"
expect_eq "listening sockets" "$(listeners "$node" | xargs)" "any:47533 loopback:47532"
check "the data is in the volume, owned by 10001" docker run --rm --pull never --entrypoint sh -v "$vol:/data:ro" "$image" -c 'test "$(stat -c %u /data/regtest)" = 10001 && test -s /data/regtest/.cookie && ls -A /data/regtest | grep -q .'
echo "info  the data folder holds: $(docker exec "$node" ls -A /data/regtest | xargs)"
check "the root file system is read-only" bash -c '! docker exec "$1" sh -c "touch /usr/local/bin/x"' _ "$node"
sleep 5
expect_eq "no block is made (does not mine)" "$(cli "$node" getblockcount)" "0"
expect_eq "processes in the container" "$(docker exec "$node" sh -c 'for p in /proc/[0-9]*; do cat "$p/comm" 2>/dev/null; done' | grep -v -e '^cat$' -e '^sh$' -e '^awk$' | LC_ALL=C sort -u | xargs)" "latarisd"

echo "== it keeps its chain across a restart, and stops on SIGTERM inside the grace period"
check "the node takes the test address" docker exec "$node" lataris-cli validateaddress "$addr"
cli "$node" generatetoaddress 3 "$addr" >/dev/null
expect_eq "blocks made on request" "$(cli "$node" getblockcount)" "3"
tip="$(cli "$node" getbestblockhash)"
stop_and_check "$node"
docker rm -f -v "$node" >/dev/null
node="$prefix-node2"
start "$node" -v "$vol:/data"
wait_healthy "$node" || bad "not healthy after the restart"
expect_eq "blocks after the restart" "$(cli "$node" getblockcount)" "3"
expect_eq "best block after the restart" "$(cli "$node" getbestblockhash)" "$tip"
stop_and_check "$node"
docker rm -f -v "$node" >/dev/null

echo "== another user id than the image's, on a folder of the host (the user running this test, $(id -u):$(id -g); Umbrel gives an app 1000:1000)"
dir="$(mktemp -d)"
dirs+=("$dir")
chmod 0700 "$dir"
node="$prefix-uid"
start "$node" --user "$(id -u):$(id -g)" -v "$dir:/data"
if wait_healthy "$node"; then ok "healthy as $(id -u):$(id -g)"; else bad "not healthy as $(id -u):$(id -g)"; docker logs "$node" 2>&1 | tail -20 >&2; fi
check "the node writes into the folder" test -s "$dir/regtest/.cookie"
expect_eq "owner of the data" "$(stat -c %u "$dir/regtest")" "$(id -u)"
stop_and_check "$node"
docker rm -f -v "$node" >/dev/null

echo "== the RPC opt-in of docs/DOCKER.md: latarisd --rpcbind=0.0.0.0 --allow-nonloopback-rpc"
node="$prefix-rpc"
start "$node" -v "$vol:/data" -- latarisd --rpcbind=0.0.0.0 --allow-nonloopback-rpc
if wait_healthy "$node"; then ok "healthy with the RPC opened inside the container"; else bad "not healthy with the RPC opened"; docker logs "$node" 2>&1 | tail -20 >&2; fi
expect_eq "listening sockets" "$(listeners "$node" | xargs)" "any:47532 any:47533"
expect_eq "published ports (the opt-in only opens it inside the container)" "$(docker port "$node" | wc -l)" "0"
stop_and_check "$node"
docker rm -f -v "$node" >/dev/null

echo "== LTR_EXPLORER=1: the block explorer beside the node (the Umbrel and StartOS apps' page)"
vol2="$prefix-data2"
volumes+=("$vol2")
docker volume create "$vol2" >/dev/null
node="$prefix-explorer"
start "$node" -v "$vol2:/data" -e LTR_EXPLORER=1
if wait_healthy "$node"; then ok "healthy with the explorer"; else bad "not healthy with the explorer"; docker logs "$node" 2>&1 | tail -20 >&2; fi
ready=""
for _ in $(seq 1 60); do
  if http_get "$node" 47535 /api/health 2>/dev/null | head -1 | grep -q ' 200 '; then ready=1; break; fi
  sleep 1
done
check "the explorer answers /api/health" test -n "$ready"
page="$(http_get "$node" 47535 / 2>/dev/null || true)"
check "the explorer serves its page" grep -qi '<html' <<<"$page"
expect_eq "listening sockets" "$(listeners "$node" | xargs)" "any:47533 any:47535 loopback:47532"
expect_eq "processes" "$(docker exec "$node" sh -c 'for p in /proc/[0-9]*; do cat "$p/comm" 2>/dev/null; done' | grep -v -e '^cat$' -e '^sh$' -e '^awk$' | LC_ALL=C sort -u | xargs)" "bash latarisd ltr-explorer"
echo "info  the data folder holds: $(docker exec "$node" ls -A /data/regtest | xargs); and /data/regtest/explorer: $(docker exec "$node" ls -A /data/regtest/explorer | xargs)"
stop_and_check "$node"
docker rm -f -v "$node" >/dev/null

echo "== with the explorer, one program ending ends the pair, so the restart policy applies to both"
for victim in latarisd ltr-explorer; do
  node="$prefix-kill"
  start "$node" -v "$vol2:/data" -e LTR_EXPLORER=1
  wait_healthy "$node" || bad "not healthy before $victim is killed"
  docker exec "$node" sh -c 'for p in /proc/[0-9]*; do [ "$(cat "$p/comm" 2>/dev/null)" = "$1" ] && kill -9 "${p#/proc/}"; done; true' _ "$victim"
  for _ in $(seq 1 30); do
    [ "$(docker inspect -f '{{.State.Running}}' "$node")" = true ] || break
    sleep 1
  done
  expect_eq "the container ends when $victim is killed" "$(docker inspect -f '{{.State.Running}}' "$node")" "false"
  expect_eq "its exit status (SIGKILL)" "$(exit_code "$node")" "137"
  docker rm -f -v "$node" >/dev/null
done

echo
echo "test.sh: $pass passed, $fail failed ($image)"
if [ "$fail" != 0 ]; then exit 1; fi
