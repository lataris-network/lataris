#!/usr/bin/env bash
# The seed memory test (contrib/deploy/README.md, "Staging"): how much memory a seed needs at its connection
# limit, under the 4 GB the seed machines have.
#
#   contrib/deploy/staging/seed-memory.sh [--peers 200] [--blocks 30000] [--hold 60] [--limit 4g]
#
# It starts the rehearsal's runtime image as a seed on regtest, with the kit's own seed settings
# (`maxconnections = 200` and `blockfilterindex`, rendered by render.sh) and a memory limit of --limit
# (a cgroup limit: the kernel kills the container if it passes it), on the host's network so peers
# can connect from addresses of their own. It mines --blocks blocks, then opens --peers connections that
# complete the handshake and ask for the whole chain twice without reading a single answer: the node
# queues up to 8 MiB for each (SPEC [P2P-11]), the worst the peers it accepts can make it hold. It prints the
# seed's resident memory before, with the peers connected, and at the end (the process's high-water mark), its
# connections, and whether the kernel killed it, and exits 0 only if it stayed alive under the limit.
# Needs docker, the rehearsal image (staging.sh up builds lataris-testnet:local), and a debug build of
# the load generator (scripts/heavy.sh cargo build -p ltr-functional-tests --example seed_load).
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$here/../../.." && pwd)"
peers=200 blocks=30000 hold=60 limit=4g
while [ $# -gt 0 ]; do
  case "$1" in
    --peers) peers="${2:?}"; shift 2 ;;
    --blocks) blocks="${2:?}"; shift 2 ;;
    --hold) hold="${2:?}"; shift 2 ;;
    --limit) limit="${2:?}"; shift 2 ;;
    -h|--help) sed -n '2,19p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "seed-memory.sh: unknown argument $1" >&2; exit 2 ;;
  esac
done
image="${LTR_IMAGE:-lataris-testnet:local}"
load="$repo/target/debug/examples/seed_load"
[ -x "$load" ] || { echo "seed-memory.sh: no $load: scripts/heavy.sh cargo build -p ltr-functional-tests --example seed_load" >&2; exit 2; }
docker image inspect "$image" >/dev/null 2>&1 || { echo "seed-memory.sh: no image $image (contrib/deploy/staging/staging.sh up builds it)" >&2; exit 2; }
# The seed's own settings, as the kit renders them for a seed.
work="$(mktemp -d)"; name="ltr-seed-memory-$$"
cleanup() { docker rm -f "$name" >/dev/null 2>&1 || true; docker volume rm -f "$name" >/dev/null 2>&1 || true; rm -rf "$work"; }
trap cleanup EXIT
"$repo/contrib/deploy/render.sh" --env "$here/site.env" --out "$work/out" --target docker website >/dev/null
seed_toml="$work/out/website/etc/lataris/seed.toml"
grep -q '^maxconnections = 200$' "$seed_toml" && grep -q '^blockfilterindex = true$' "$seed_toml" \
  || { echo "seed-memory.sh: the rendered seed settings lack maxconnections = 200 or blockfilterindex" >&2; exit 1; }
chmod 0644 "$seed_toml"
p2p=47633 rpc=47632
docker volume create "$name" >/dev/null
docker run -d --name "$name" --network host --memory "$limit" --memory-swap "$limit" --init \
  --cap-drop ALL --security-opt no-new-privileges:true \
  -e LTR_RPCUSER=u -e LTR_RPCPASSWORD=p -v "$name:/data" -v "$seed_toml:/etc/lataris/lataris.toml:ro" \
  "$image" latarisd --network regtest --datadir /data --conf /etc/lataris/lataris.toml \
  --p2pport "$p2p" --rpcport "$rpc" --rpcbind 127.0.0.1 >/dev/null
cli() { docker exec -e LTR_RPCUSER=u -e LTR_RPCPASSWORD=p "$name" lataris-cli --network regtest --rpcport "$rpc" "$@"; }
for _ in $(seq 1 60); do cli getblockcount >/dev/null 2>&1 && break; sleep 1; done
cli getblockcount >/dev/null || { docker logs "$name" | tail -5; echo "seed-memory.sh: the seed did not start" >&2; exit 1; }
BURN=rlt1p35whm2hymh3z099rjy864adhrz3hafujtzydnucednl9p4pnalds4lkcst
mined=0
while [ "$mined" -lt "$blocks" ]; do
  step=$(( blocks - mined < 2000 ? blocks - mined : 2000 ))
  cli generatetoaddress "$step" "$BURN" >/dev/null
  mined=$((mined + step))
done
rss() { docker exec "$name" sh -c 'for p in /proc/[0-9]*; do [ "$(cat "$p/comm" 2>/dev/null)" = latarisd ] && sed -n "s/^\(VmRSS\|VmHWM\):[[:space:]]*\(.*\) kB/\1 \2/p" "$p/status"; done'; }
mib() { awk -v k="$1" 'BEGIN { printf "%.0f", k / 1024 }'; }
field() { awk -v f="$1" '$1 == f { print $2 }'; }
size="$(cli getblockhash 1000 | xargs -I{} docker exec -e LTR_RPCUSER=u -e LTR_RPCPASSWORD=p "$name" lataris-cli --network regtest --rpcport "$rpc" getblock {} 0 | tr -d '\n' | wc -c)"
echo "seed: $blocks blocks (about $((size / 2)) bytes each), limit $limit, $(cli getblockcount | tr -d '\n') blocks"
before="$(rss | field VmRSS)"
echo "resident before the peers: $(mib "$before") MiB"
"$load" "127.0.0.1:$p2p" "http://127.0.0.1:$rpc/" u p "$peers" "$hold" > "$work/load.log" 2>&1 &
load_pid=$!
peak=0
for _ in $(seq 1 $((hold + 300))); do
  kill -0 "$load_pid" 2>/dev/null || break
  cur="$(rss | field VmRSS || true)"; [ -z "$cur" ] || [ "$cur" -le "$peak" ] || peak="$cur"
  grep -q '^ready' "$work/load.log" 2>/dev/null && break
  sleep 1
done
# Hold with the peers connected, sampling.
for _ in $(seq 1 "$hold"); do
  kill -0 "$load_pid" 2>/dev/null || break
  cur="$(rss | field VmRSS || true)"; [ -z "$cur" ] || [ "$cur" -le "$peak" ] || peak="$cur"
  sleep 1
done
conns="$(cli getconnectioncount 2>/dev/null | tr -d '[:space:]' || echo '?')"
hwm="$(rss | field VmHWM || true)"
killed="$(docker inspect -f '{{.State.OOMKilled}}' "$name")"
running="$(docker inspect -f '{{.State.Running}}' "$name")"
kill "$load_pid" 2>/dev/null || true
echo "load generator: $(tr '\n' ' ' < "$work/load.log")"
echo "connections held at the end: $conns (of $peers asked; the seed takes up to 200)"
echo "resident, highest sampled: $(mib "$peak") MiB; the process's high-water mark: $(mib "${hwm:-0}") MiB; limit $limit"
echo "killed by the kernel for memory: $killed; still running: $running"
[ "$killed" = false ] && [ "$running" = true ]
