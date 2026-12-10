#!/usr/bin/env bash
# lataris-snapshot: a consistent copy of this machine's Lataris state (contrib/deploy/README.md, "Backups").
# Installed as /usr/local/sbin/lataris-snapshot by provision.sh; lataris-snapshot.timer runs it weekly.
#
#   lataris-snapshot [--node] [--out DIR]
#
# Each state directory is copied with its services stopped (redb files are only consistent when
# closed), then the services start again; a copy takes seconds for a wallet or a ledger:
#   /var/lib/lataris-faucet  the faucet's wallet service and the faucet (lataris-walletd, lataris-faucet,
#                            and lataris-miner, which pays the wallet)
#   /var/lib/lataris-pool    the pool's PPLNS ledger (lataris-pool): what miners are owed
#   /var/lib/lataris         with --node only: the node's chain and the explorer's index. Both can be
#                            rebuilt from the network, so by default they are not copied (they are large,
#                            and the node and everything that follows it stop for the copy)
# Archives: DIR (default /var/backups/lataris)/<host>-<what>-<UTC time>.tar.zst.age, encrypted to
# LTR_BACKUP_AGE_RECIPIENT (/etc/lataris/backup.env); without a recipient nothing is written. The newest
# LTR_BACKUP_KEEP (default 4) of each kind are kept. Copy them off the machine: contrib/deploy/README.md.
set -euo pipefail
out=/var/backups/lataris
with_node=0
while [ $# -gt 0 ]; do
  case "$1" in
    --node) with_node=1; shift ;;
    --out) out="${2:?}"; shift 2 ;;
    -h|--help) sed -n '2,20p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "lataris-snapshot: unknown argument $1" >&2; exit 2 ;;
  esac
done
[ "$(id -u)" = 0 ] || { echo "lataris-snapshot: run as root" >&2; exit 1; }
if [ -f /etc/lataris/backup.env ]; then
  while IFS= read -r line; do
    case "$line" in
      LTR_BACKUP_AGE_RECIPIENT=*) LTR_BACKUP_AGE_RECIPIENT="${LTR_BACKUP_AGE_RECIPIENT:-${line#*=}}" ;;
      LTR_BACKUP_KEEP=*) LTR_BACKUP_KEEP="${LTR_BACKUP_KEEP:-${line#*=}}" ;;
    esac
  done < /etc/lataris/backup.env
fi
recipient="${LTR_BACKUP_AGE_RECIPIENT:-}"
keep="${LTR_BACKUP_KEEP:-4}"
[[ "$recipient" == age1* ]] || { echo "lataris-snapshot: LTR_BACKUP_AGE_RECIPIENT (an age1… public key) is not set in /etc/lataris/backup.env" >&2; exit 1; }
[[ "$keep" =~ ^[1-9][0-9]*$ ]] || { echo "lataris-snapshot: LTR_BACKUP_KEEP must be a number above 0" >&2; exit 1; }
if ! command -v age >/dev/null || ! command -v zstd >/dev/null; then
  echo "lataris-snapshot: needs age and zstd" >&2; exit 1
fi
install -d -m 0700 "$out"
host="$(hostname -s)"
stamp="$(date -u +%Y%m%dT%H%M%SZ)"
status=0

# snapshot WHAT DIR UNIT...: stop the units that are running, archive DIR, start them again.
snapshot() {
  local what="$1" dir="$2"; shift 2
  local units=() u file
  [ -d "$dir" ] || return 0
  for u in "$@"; do systemctl is-active --quiet "$u" && units+=("$u"); done
  file="$out/$host-$what-$stamp.tar.zst.age"
  echo "lataris-snapshot: $dir (stopping: ${units[*]:-nothing})"
  [ ${#units[@]} -eq 0 ] || systemctl stop "${units[@]}"
  if tar -C "$(dirname "$dir")" --numeric-owner -cf - "$(basename "$dir")" | zstd -q -T0 -19 | age -r "$recipient" > "$file.part"; then
    mv "$file.part" "$file"
    echo "lataris-snapshot: wrote $file ($(du -h "$file" | cut -f1)), sha256 $(sha256sum "$file" | cut -d' ' -f1)"
  else
    rm -f "$file.part"
    echo "lataris-snapshot: FAILED to archive $dir" >&2
    status=1
  fi
  # Started again in the order they depend on each other (systemd orders them).
  [ ${#units[@]} -eq 0 ] || systemctl start "${units[@]}"
  # Keep the newest $keep of this kind.
  { ls -1t "$out/$host-$what-"*.tar.zst.age 2>/dev/null || true; } | tail -n +"$((keep + 1))" | xargs -r rm -f --
}

snapshot faucet /var/lib/lataris-faucet lataris-faucet.service lataris-miner.service lataris-walletd.service
snapshot pool /var/lib/lataris-pool lataris-pool.service
if [ "$with_node" = 1 ]; then
  snapshot node /var/lib/lataris lataris-explorer.service lataris-faucet.service lataris-miner.service \
    lataris-walletd.service lataris-pool.service lataris-node.service
fi
exit "$status"
