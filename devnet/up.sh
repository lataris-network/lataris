#!/usr/bin/env bash
# Start a local devnet from host-built binaries: three nodes in a mesh, the miner, the explorer and
# two wallet services (alice with the web wallet, bob to pay). Everything binds to 127.0.0.1.
#
#   devnet/up.sh [--build]        --build: release-build the binaries and web apps first
#   devnet/down.sh                stop it all (data kept); devnet/down.sh --wipe also deletes it
#
# Environment: DEVNET_DIR (default devnet/data), DEVNET_BIN (default target/release),
# DEVNET_MINER_THREADS (default 2), DEVNET_MINER_MODE (fast, light or auto, the miner's --mode; default auto).
# Ports: docs/DEVNET.md, "Local devnet".
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
# shellcheck source=devnet/ports.sh
. devnet/ports.sh

build=0
for a in "$@"; do
  case "$a" in
    --build) build=1 ;;
    -h | --help) sed -n '2,10p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "up.sh: unknown argument $a" >&2; exit 2 ;;
  esac
done

BINS=(latarisd lataris-cli ltr-miner ltr-walletd ltr-wallet-cli ltr-explorer)
if [ "$build" = 1 ]; then
  . scripts/env.sh
  pkgs=()
  for b in latarisd ltr-miner ltr-walletd ltr-explorer; do pkgs+=(-p "$b"); done
  scripts/heavy.sh cargo build --release --locked "${pkgs[@]}"
  scripts/heavy.sh pnpm install --frozen-lockfile
  scripts/heavy.sh pnpm --filter @ltr/wallet-web --filter @ltr/explorer-web build
fi
for b in "${BINS[@]}"; do
  [ -x "$BIN/$b" ] || { echo "up.sh: $BIN/$b is missing: run devnet/up.sh --build" >&2; exit 1; }
done
for app in wallet-web explorer-web; do
  [ -f "apps/$app/dist/index.html" ] || { echo "up.sh: apps/$app/dist is missing: run devnet/up.sh --build" >&2; exit 1; }
done

mkdir -p "$DEVNET_DIR/run" "$DEVNET_DIR/logs"
chmod 700 "$DEVNET_DIR"

# Refuse to start over a running devnet or a port someone else holds.
for name in node1 node2 node3 miner explorer alice bob; do
  if pid_alive "$name"; then
    echo "up.sh: $name is already running (pid $(cat "$DEVNET_DIR/run/$name.pid")); devnet/down.sh first" >&2
    exit 1
  fi
done
for port in "${ALL_PORTS[@]}"; do
  if [ -n "$(ss -Hltn "sport = :$port")" ]; then
    echo "up.sh: port $port is in use:" >&2
    ss -Hltnp "sport = :$port" >&2 || true
    exit 1
  fi
done

# start NAME COMMAND... : run in the background, log to logs/NAME.log, record the pid.
start() {
  local name="$1"
  shift
  "$@" >>"$DEVNET_DIR/logs/$name.log" 2>&1 &
  echo $! >"$DEVNET_DIR/run/$name.pid"
}

# wait_for WHAT SECONDS COMMAND... : until the command succeeds.
wait_for() {
  local what="$1" secs="$2"
  shift 2
  for _ in $(seq $((secs * 4))); do
    if "$@" >/dev/null 2>&1; then return 0; fi
    sleep 0.25
  done
  echo "up.sh: $what did not come up; see $DEVNET_DIR/logs" >&2
  exit 1
}

node_args() { # node_args N
  local i="$1"
  local args=(--network devnet --datadir "$DEVNET_DIR/node$i"
    --rpcport "$(rpc_port "$i")" --p2pport "$(p2p_port "$i")" --metricsport "$(metrics_port "$i")"
    --log "${DEVNET_LOG:-info}" --noseeds)
  # No seeds: the devnet's DNS seeds are the public testnet's, and this devnet stays on its own.
  # A full mesh: each node keeps a manual connection to the ones started before it.
  for ((j = 1; j < i; j++)); do args+=(--addnode "127.0.0.1:$(p2p_port "$j")"); done
  printf '%s\n' "${args[@]}"
}

for i in 1 2 3; do
  mapfile -t args < <(node_args "$i")
  start "node$i" "$BIN/latarisd" "${args[@]}"
  wait_for "node$i" 60 cli "$i" getblockcount
done
echo "nodes:     RPC 127.0.0.1:$(rpc_port 1), :$(rpc_port 2), :$(rpc_port 3)  (metrics :$(metrics_port 1)/metrics …)"

# Wallet services: alice on node 1, bob on node 3. Each is created on first start with a random
# password kept in DEVNET_DIR (mode 0600): devnet coins are worthless, and the check needs them.
wallet_up() { # wallet_up NAME NODE PORT
  local name="$1" node="$2" port="$3"
  start "$name" "$BIN/ltr-walletd" --network devnet --datadir "$DEVNET_DIR/$name" \
    --rpcport "$port" --node-url "http://127.0.0.1:$(rpc_port "$node")/" \
    --node-cookie "$DEVNET_DIR/node$node/devnet/.cookie" \
    --web-dir "$ROOT/apps/wallet-web/dist" --log "${DEVNET_LOG:-info}"
  wait_for "$name's wallet service" 60 wcli "$name" call getwalletinfo
  python3 -I devnet/devnet.py ensure-wallet --name "$name" --dir "$DEVNET_DIR" --port "$port"
}
wallet_up alice 1 "$ALICE_PORT"
wallet_up bob 3 "$BOB_PORT"

mining_address="$(python3 -I devnet/devnet.py mining-address --dir "$DEVNET_DIR" --port "$ALICE_PORT")"
start miner "$BIN/ltr-miner" --network devnet --address "$mining_address" \
  --threads "${DEVNET_MINER_THREADS:-2}" --mode "${DEVNET_MINER_MODE:-auto}" --node-url "http://127.0.0.1:$(rpc_port 3)/" \
  --node-cookie "$DEVNET_DIR/node3/devnet/.cookie" --stats-secs 60 --log "${DEVNET_LOG:-info}"
echo "miner:     ${DEVNET_MINER_THREADS:-2} threads (${DEVNET_MINER_MODE:-auto} mode) on node 3, paying alice ($mining_address)"

start explorer "$BIN/ltr-explorer" --network devnet --datadir "$DEVNET_DIR/explorer" \
  --port "$EXPLORER_PORT" --node-url "http://127.0.0.1:$(rpc_port 2)/" \
  --node-cookie "$DEVNET_DIR/node2/devnet/.cookie" \
  --web-dir "$ROOT/apps/explorer-web/dist" --log "${DEVNET_LOG:-info}"
wait_for explorer 60 curl -fsS "http://127.0.0.1:$EXPLORER_PORT/api/health"
echo "explorer:  http://127.0.0.1:$EXPLORER_PORT/  (follows node 2)"

echo "wallets:   alice (node 1)  $(wcli alice weburl)"
echo "           bob   (node 3)  $(wcli bob weburl)"
echo "           passwords in $DEVNET_DIR/alice.password and bob.password"
echo "Coinbase coins mature after 100 blocks (about 50 minutes at 30-second blocks)."
echo "Logs in $DEVNET_DIR/logs; stop with devnet/down.sh; the full success check: python3 -I devnet/devnet.py check"
