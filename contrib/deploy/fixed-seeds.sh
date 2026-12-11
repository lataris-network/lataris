#!/usr/bin/env bash
# Print the Rust lines for the testnet's fixed seeds (crates/ltr-p2p/src/seeds.rs, `fixed_seeds`) from the
# seed servers' addresses, once the DNS names point at them:
#
#   contrib/deploy/fixed-seeds.sh [--env FILE]       (default contrib/deploy/site.env)
#
# Each seed's IPv4 and IPv6 addresses are looked up and printed as `"ip:47433".parse()` entries, the match
# arm to paste into `fixed_seeds`. Compiled-in addresses cannot move without a release, so fill them only
# when the servers' addresses are stable, and run this again if a seed moves. Needs getent.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
env_file="$here/site.env"
if [ "${1:-}" = --env ]; then env_file="${2:?--env needs a file}"; fi
[ -f "$env_file" ] || { echo "fixed-seeds.sh: no settings file $env_file" >&2; exit 2; }
port=47433
hosts=()
for k in SEED1_HOST SEED2_HOST SEED3_HOST; do
  h="$(sed -n "s/^$k=//p" "$env_file" | head -1)"
  [ -n "$h" ] || { echo "fixed-seeds.sh: $k is not set in $env_file" >&2; exit 2; }
  hosts+=("$h")
done
echo "        Network::Devnet => [ // $(date -u +%Y-%m-%d), from ${hosts[*]}"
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
