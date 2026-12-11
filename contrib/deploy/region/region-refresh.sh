#!/bin/sh
# Fetch the DB-IP Lite country file that ltr-explorer's /api/region reads (docs/EXPLORER.md, "The region
# hint"). POSIX sh, curl and gzip only (it also runs in the Docker variant's small image).
#
#   region-refresh.sh [--dir DIR] [--loop DAYS]
#
# --dir   where country.mmdb lives (default /var/lib/lataris-region; DIR must exist and be writable)
# --loop  keep running: refresh now, then every DAYS days (the Docker variant; natively a systemd timer
#         runs the script once a month instead). A failed refresh keeps the file already there, and is
#         tried again an hour later.
#
# DB-IP publishes the file on the first days of each month at
# https://download.db-ip.com/free/dbip-country-lite-YYYY-MM.mmdb.gz: this month's, or last month's when
# this month's is not out yet. The download is checked before it replaces the file (a MaxMind DB of the
# DB-IP Country Lite kind, between 1 and 200 MB; the download and its unpacking stop at 200 MB as they run,
# LTR_REGION_MAX_BYTES) and put in place by a rename, so the explorer never reads
# half a file; it notices the new file by itself within the hour. The file is licensed CC BY 4.0: the
# credit is on the explorer's API page and in docs/EXPLORER.md ("IP Geolocation by DB-IP",
# https://db-ip.com).
set -eu
dir=/var/lib/lataris-region
loop=""
while [ $# -gt 0 ]; do
  case "$1" in
    --dir) dir="${2:?}"; shift 2 ;;
    --loop) loop="${2:?}"; shift 2 ;;
    -h|--help) sed -n '2,20p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "region-refresh.sh: unknown argument $1" >&2; exit 2 ;;
  esac
done
base="${LTR_REGION_URL:-https://download.db-ip.com/free}"
min_bytes="${LTR_REGION_MIN_BYTES:-1000000}"
# The most a download, and the file it unpacks to, may hold. Both stop at it as they run: curl ends a
# transfer that passes it, and unpacking writes one byte past it at most, which the size check refuses.
max_bytes="${LTR_REGION_MAX_BYTES:-200000000}"

refresh() {
  tmp="$(mktemp "$dir/.country.XXXXXX")"
  trap 'rm -f "$tmp" "$tmp.gz"' EXIT
  for month in "$(date -u +%Y-%m)" "$(date -u -d "$(date -u +%Y-%m-15) -1 month" +%Y-%m 2>/dev/null || true)"; do
    [ -n "$month" ] || continue
    if curl -fsS --proto '=https,file' --tlsv1.2 --max-time 300 --retry 2 --max-filesize "$max_bytes" \
         -o "$tmp.gz" "$base/dbip-country-lite-$month.mmdb.gz" 2>/dev/null \
       && [ "$(wc -c < "$tmp.gz")" -le "$max_bytes" ]; then
      gzip -dc < "$tmp.gz" 2>/dev/null | head -c "$((max_bytes + 1))" > "$tmp"
      size="$(wc -c < "$tmp")"
      if [ "$size" -ge "$min_bytes" ] && [ "$size" -le "$max_bytes" ] \
         && grep -aq 'MaxMind.com' "$tmp" && grep -aq 'DBIP-Country-Lite' "$tmp"; then
        chmod 0644 "$tmp"
        mv -f "$tmp" "$dir/country.mmdb"
        echo "region-refresh.sh: country.mmdb is DB-IP's $month file ($size bytes)"
        trap - EXIT; rm -f "$tmp.gz"
        return 0
      fi
      echo "region-refresh.sh: the $month download is not a DB-IP country file: kept the file already here" >&2
    fi
  done
  echo "region-refresh.sh: no file fetched; kept the one already here (if any)" >&2
  return 1
}

if [ -z "$loop" ]; then refresh; exit $?; fi
while :; do
  if refresh; then sleep $((loop * 86400)); else sleep 3600; fi
done
