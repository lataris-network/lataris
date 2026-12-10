# Shared by up.sh, down.sh and status.sh: where the devnet lives and which ports it uses.
# Node i (1..3): RPC 47422+10i, P2P RPC+1, metrics RPC+4. Node 1 keeps the devnet's default ports
# (RPC 47432, P2P 47433), so the CLIs need no --rpcport for it.
# shellcheck shell=bash
DEVNET_DIR="${DEVNET_DIR:-$ROOT/devnet/data}"
BIN="${DEVNET_BIN:-$ROOT/target/release}"

rpc_port() { echo $((47422 + 10 * $1)); }
p2p_port() { echo $((47423 + 10 * $1)); }
metrics_port() { echo $((47426 + 10 * $1)); }
ALICE_PORT=47434     # node 1's RPC port plus two: the devnet's default wallet port
BOB_PORT=47454       # node 3's
EXPLORER_PORT=47435  # the devnet's default explorer port
ALL_PORTS=()
for _i in 1 2 3; do ALL_PORTS+=("$(rpc_port $_i)" "$(p2p_port $_i)" "$(metrics_port $_i)"); done
ALL_PORTS+=("$ALICE_PORT" "$BOB_PORT" "$EXPLORER_PORT")
unset _i

# cli N ARGS... : lataris-cli against node N.
cli() {
  local i="$1"
  shift
  "$BIN/lataris-cli" --network devnet --datadir "$DEVNET_DIR/node$i" --rpcport "$(rpc_port "$i")" "$@"
}

# wcli NAME ARGS... : ltr-wallet-cli for wallet service NAME (alice or bob).
wcli() {
  local name="$1" port
  shift
  case "$name" in alice) port=$ALICE_PORT ;; bob) port=$BOB_PORT ;; *) return 2 ;; esac
  local cmd="$1"
  shift
  "$BIN/ltr-wallet-cli" --network devnet --datadir "$DEVNET_DIR/$name" "$cmd" --rpcport "$port" "$@"
}

# pid_alive NAME : the process recorded in run/NAME.pid is still running.
pid_alive() {
  local f="$DEVNET_DIR/run/$1.pid"
  [ -f "$f" ] && kill -0 "$(cat "$f")" 2>/dev/null
}
