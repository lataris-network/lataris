#!/bin/sh
# An external heartbeat for the status machine (contrib/deploy/README.md, "The heartbeat"): when the
# status probe's file is fresh, ask the URL the operator set. A free service that expects a ping and
# alerts when it stops (healthchecks.io, Uptime Kuma, a cron monitor) then tells the operator that this
# machine, or its probe, is down: nothing else watches the status machine itself.
#
#   heartbeat.sh URL_FILE STATUS_JSON
#
# URL_FILE holds one https:// URL (root-only: the address of such a monitor is its secret). The URL is
# never printed and not put on a command line. STATUS_JSON must have been written in the last 3 minutes
# (a probe that stopped sends no heartbeat).
set -eu
url_file="${1:?URL_FILE}" status="${2:?STATUS_JSON}"
[ -s "$url_file" ] || { echo "heartbeat: no URL set"; exit 0; }
now="$(date +%s)"
mtime="$(stat -c %Y "$status" 2>/dev/null || echo 0)"
if [ $((now - mtime)) -gt 180 ]; then
  echo "heartbeat: the status file is older than 3 minutes: no heartbeat sent" >&2
  exit 1
fi
# The URL goes to curl in a config file on a pipe (never argv).
printf 'url = "%s"\n' "$(tr -d '\r\n"' < "$url_file")" \
  | curl -fsS --proto '=https' --tlsv1.2 --max-time 15 --retry 2 -o /dev/null -K -
echo "heartbeat: sent"
