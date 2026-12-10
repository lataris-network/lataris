#!/usr/bin/env bash
# Join the Lataris public testnet (the devnet network) with a node of your own.
#
#   scripts/join-testnet.sh [--build] [--datadir DIR] [--addnode HOST[:PORT]]... [--listen] [--foreground]
#
#   --build        build latarisd and ltr-walletd first (cargo build --release --locked)
#   --datadir DIR  base data directory (default ~/.lataris; the node uses DIR/devnet)
#   --addnode PEER a testnet peer to connect to (repeatable; also LTR_TESTNET_PEERS="a b")
#   --listen       accept inbound peers on all addresses (default: loopback only)
#   --foreground   run the node in this terminal instead of in the background
#
# Environment: LTR_BIN (default target/release), LTR_TESTNET_PEERS, LTR_TESTNET_FAUCET_URL and
# LTR_TESTNET_EXPLORER_URL (printed at the end when set). Testnet coins have no value and the testnet
# may be reset. Details: docs/TESTNET.md.
# Started as `zsh scripts/join-testnet.sh` or `sh …`: run it under bash (this line is POSIX).
if [ -z "${BASH_VERSION:-}" ]; then exec bash "$0" "$@"; fi
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

usage() { awk 'NR > 1 && /^#/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "$0"; }

build=0
listen=0
foreground=0
datadir="${HOME:?HOME is not set}/.lataris"
peers=()
if [ -n "${LTR_TESTNET_PEERS:-}" ]; then
  read -r -a peers <<<"$LTR_TESTNET_PEERS"
fi
while [ "$#" -gt 0 ]; do
  case "$1" in
    --build) build=1 ;;
    --listen) listen=1 ;;
    --foreground) foreground=1 ;;
    --datadir)
      [ "$#" -ge 2 ] || { echo "join-testnet.sh: --datadir needs a directory" >&2; exit 2; }
      datadir="$2"
      shift
      ;;
    --addnode)
      [ "$#" -ge 2 ] || { echo "join-testnet.sh: --addnode needs HOST[:PORT]" >&2; exit 2; }
      peers+=("$2")
      shift
      ;;
    -h | --help) usage; exit 0 ;;
    *) echo "join-testnet.sh: unknown argument: $1 (see --help)" >&2; exit 2 ;;
  esac
  shift
done

BIN="${LTR_BIN:-$ROOT/target/release}"

if [ "$build" = 1 ]; then
  # shellcheck source=scripts/env.sh
  . scripts/env.sh
  # Through heavy.sh, so the build waits for any other heavy job on this machine (and runs under the
  # memory watchdog when .heavy.local configures one).
  HEAVY_LABEL=join-testnet scripts/heavy.sh cargo build --release --locked -p latarisd -p ltr-walletd
fi

for b in latarisd lataris-cli ltr-walletd ltr-wallet-cli; do
  if [ ! -x "$BIN/$b" ]; then
    echo "join-testnet.sh: $BIN/$b is missing: run scripts/join-testnet.sh --build (or set LTR_BIN)" >&2
    exit 1
  fi
done

mkdir -p "$datadir"
chmod 700 "$datadir"
datadir="$(cd "$datadir" && pwd)"
cli=("$BIN/lataris-cli" --network devnet --datadir "$datadir")

# The shell-quoted form of a command, to print (safe to paste into bash or zsh).
quoted() { printf '%q ' "$@"; }

print_next_steps() {
  local log="$1"
  cat <<EOF

The node is on the Lataris testnet (network "devnet": 30-second blocks, addresses start tlt1).
Testnet coins have no value, and the testnet may be reset.
  data:     $datadir/devnet
  log:      $log
  status:   $(quoted "${cli[@]}" getblockchaininfo)
  peers:    $(quoted "${cli[@]}" getpeerinfo)
  stop:     $(quoted "${cli[@]}" stop)

A wallet (in a second terminal; the service follows this node):
  $(quoted "$BIN/ltr-walletd" --network devnet --datadir "$datadir")
  $(quoted "$BIN/ltr-wallet-cli" --network devnet --datadir "$datadir" call createwallet -)
     (then type a long password of your own, with letters in it, press Enter and Ctrl-D; read from
     standard input, it stays out of your shell history and the process list. It prints your
     24 words once: write them down)
  $(quoted "$BIN/ltr-wallet-cli" --network devnet --datadir "$datadir" call getnewaddress)
EOF
  if [ -n "${LTR_TESTNET_FAUCET_URL:-}" ]; then
    echo "Test coins: the faucet at $LTR_TESTNET_FAUCET_URL pays to that address."
  else
    echo "Test coins: no public faucet is announced yet. docs/TESTNET.md shows how to run one"
    echo "  (ltr-faucet), or ask a testnet operator for theirs (LTR_TESTNET_FAUCET_URL prints it here)."
  fi
  if [ -n "${LTR_TESTNET_EXPLORER_URL:-}" ]; then
    echo "Explorer: $LTR_TESTNET_EXPLORER_URL"
  else
    echo "Explorer: none is announced yet; run your own with ltr-explorer (docs/EXPLORER.md)."
  fi
}

if "${cli[@]}" getblockcount >/dev/null 2>&1; then
  echo "join-testnet.sh: a testnet node is already running with $datadir"
  print_next_steps "(see where it was started)"
  exit 0
fi

args=(--network devnet --datadir "$datadir")
if [ "${#peers[@]}" -gt 0 ]; then
  for p in "${peers[@]}"; do args+=(--addnode "$p"); done
else
  cat >&2 <<'EOF'
join-testnet.sh: no peers given. The testnet has no seed nodes yet (nobody runs public DNS or fixed
seeds for it, SPEC [P2P-23]), so the node cannot find the network by itself. Give a peer you know
with --addnode HOST[:PORT] (the testnet P2P port is 47433), or set LTR_TESTNET_PEERS.
The node starts anyway; it keeps any peers it learns for the next start.
EOF
fi
if [ "$listen" = 1 ]; then args+=(--p2pbind 0.0.0.0); fi

if [ "$foreground" = 1 ]; then
  print_next_steps "this terminal"
  echo
  exec "$BIN/latarisd" "${args[@]}"
fi

log="$datadir/latarisd-devnet.log"
pidfile="$datadir/latarisd-devnet.pid"
nohup "$BIN/latarisd" "${args[@]}" >>"$log" 2>&1 &
pid=$!
echo "$pid" >"$pidfile"
echo "join-testnet.sh: started latarisd (pid $pid); waiting for it to answer…"
if ! "${cli[@]}" --rpcwait 60 getblockcount >/dev/null; then
  echo "join-testnet.sh: the node did not answer within 60 s; the end of $log:" >&2
  tail -n 20 "$log" >&2 || true
  exit 1
fi
print_next_steps "$log"
