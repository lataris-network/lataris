#!/usr/bin/env bash
# Print the Rust lines for a network's fixed seeds (crates/ltr-p2p/src/seeds.rs, `fixed_seeds`) from the
# seed servers' addresses, once the DNS names point at them:
#
#   contrib/deploy/fixed-seeds.sh [--network main|testnet] [--env FILE]   (default: testnet, site.env)
#
# The same three seed servers serve main and the testnet (each runs a node of both). Each seed's IPv4 and
# IPv6 addresses are looked up and printed as `"ip:port"` entries on the network's P2P port (main 47333,
# testnet 47433): the match arm to paste into `fixed_seeds`. Compiled-in addresses cannot move without a
# release, so fill them only when the servers' addresses are stable, and run this again if a seed moves.
# Needs getent.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
env_file="$here/site.env"
network=testnet
while [ $# -gt 0 ]; do
  case "$1" in
    --env) env_file="${2:?--env needs a file}"; shift 2 ;;
    --network) network="${2:?--network needs main or testnet}"; shift 2 ;;
    *) echo "fixed-seeds.sh: unknown argument $1" >&2; exit 2 ;;
  esac
done
case "$network" in
  main) port=47333 arm=Main ;;
  testnet|devnet) port=47433 arm=Devnet ;;
  *) echo "fixed-seeds.sh: --network is main or testnet, not $network" >&2; exit 2 ;;
esac
[ -f "$env_file" ] || { echo "fixed-seeds.sh: no settings file $env_file" >&2; exit 2; }
hosts=()
for k in SEED1_HOST SEED2_HOST SEED3_HOST; do
  h="$(sed -n "s/^$k=//p" "$env_file" | head -1)"
  [ -n "$h" ] || { echo "fixed-seeds.sh: $k is not set in $env_file" >&2; exit 2; }
  hosts+=("$h")
done
echo "        Network::$arm => [ // $(date -u +%Y-%m-%d), from ${hosts[*]}"
for h in "${hosts[@]}"; do
  found=0
  while read -r _ addr _; do
    [ -n "$addr" ] || continue
    found=1
    if [[ "$addr" == *:* ]]; then printf '            "[%s]:%s",   // %s\n' "$addr" "$port" "$h"
    else printf '            "%s:%s",   // %s\n' "$addr" "$port" "$h"; fi
  done < <(getent ahosts "$h" | awk '$2 == "STREAM" { print $2, $1 }' | sort -u | awk '{ print "x", $2 }')
  [ "$found" = 1 ] || echo "fixed-seeds.sh: $h does not resolve (is its DNS record there?)" >&2
done
echo '        ]'
