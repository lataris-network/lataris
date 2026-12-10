#!/usr/bin/env bash
# Per-service RPC credentials for latarisd (contrib/deploy/README.md, "Secrets"). provision.sh and
# docker-secrets.sh run it; it needs bash and python3, not the node.
#
#   rpc-credentials.sh --dir DIR --conf-in FILE --conf-out FILE [options] [NAME:ROLE ...]
#
# For each NAME:ROLE (ROLE: read, mining, wallet or admin) it keeps two files in DIR (mode 0700):
#   DIR/NAME          "NAME:<password>", the form a client reads with --node-cookie: the service's own
#                     password, and nothing else
#   DIR/NAME.rpcauth  latarisd's hashed line "NAME:ROLE:<salt-hex>$<hmac-hex>": HMAC-SHA256 with the
#                     salt's 16 bytes as key and the password as message (mode 0600, never mounted)
# A pair that exists with the same role is kept; a new name or a changed role draws a new password and
# salt. Pairs in DIR for names not given are deleted, so a service that left the machine loses its access.
# FILE (--conf-out) is --conf-in with `rpcauth = [ … ]`, the given names' lines, put first (top level:
# every network), so latarisd reads them with --conf. No password is ever printed or put on a command line.
#
#   --cred-mode MODE    mode of DIR/NAME (default 0600: root alone, for systemd's LoadCredential)
#   --cred-group GROUP  group of DIR/NAME (default: left as it is)
#   --conf-mode MODE    mode of --conf-out (default 0640)
#   --conf-group GROUP  group of --conf-out (default: left as it is), the node's
set -euo pipefail
dir="" conf_in="" conf_out="" cred_mode=0600 cred_group="" conf_mode=0640 conf_group=""
clients=()
die() { echo "rpc-credentials.sh: $*" >&2; exit 2; }
while [ $# -gt 0 ]; do
  case "$1" in
    --dir) dir="${2:?}"; shift 2 ;;
    --conf-in) conf_in="${2:?}"; shift 2 ;;
    --conf-out) conf_out="${2:?}"; shift 2 ;;
    --cred-mode) cred_mode="${2:?}"; shift 2 ;;
    --cred-group) cred_group="${2:?}"; shift 2 ;;
    --conf-mode) conf_mode="${2:?}"; shift 2 ;;
    --conf-group) conf_group="${2:?}"; shift 2 ;;
    -h|--help) sed -n '2,20p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    -*) die "unknown option $1" ;;
    *) clients+=("$1"); shift ;;
  esac
done
[ -n "$dir" ] && [ -n "$conf_in" ] && [ -n "$conf_out" ] || die "--dir, --conf-in and --conf-out are needed (--help)"
[ -f "$conf_in" ] || die "no file $conf_in"
for m in "$cred_mode" "$conf_mode"; do [[ "$m" =~ ^0[0-7]{3}$ ]] || die "a mode is four octal digits, not $m"; done
# The node's settings must not hold rpcauth of their own: a second key would make the file invalid.
! grep -qE '^[[:space:]]*rpcauth[[:space:]]*=' "$conf_in" || die "$conf_in already sets rpcauth"
declare -A wanted=()
for c in "${clients[@]}"; do
  [[ "$c" =~ ^([a-z][a-z0-9_-]{0,31}):(read|mining|wallet|admin)$ ]] || die "not NAME:ROLE (role read, mining, wallet or admin): $c"
  [ -z "${wanted[${BASH_REMATCH[1]}]-}" ] || die "${BASH_REMATCH[1]} is given twice"
  wanted[${BASH_REMATCH[1]}]="${BASH_REMATCH[2]}"
done

umask 077
install -d -m 0700 "$dir"
chmod 0700 "$dir"

# rpcauth_line NAME ROLE < PASSWORD: the hashed line, with a fresh random salt.
rpcauth_line() {
  python3 -I -c '
import hashlib, hmac, os, sys
name, role = sys.argv[1], sys.argv[2]
password = sys.stdin.read()
salt = os.urandom(16)
print("%s:%s:%s$%s" % (name, role, salt.hex(), hmac.new(salt, password.encode(), hashlib.sha256).hexdigest()))
' "$1" "$2"
}

lines=()
mapfile -t names < <(printf '%s\n' "${!wanted[@]}" | LC_ALL=C sort)
for name in "${names[@]}"; do
  [ -n "$name" ] || continue
  role="${wanted[$name]}"
  cred="$dir/$name" auth="$dir/$name.rpcauth"
  if [ -s "$cred" ] && [ -s "$auth" ] && [[ "$(cat "$auth")" == "$name:$role:"* ]] && [[ "$(cat "$cred")" == "$name:"* ]]; then
    echo "rpc-credentials.sh: $name ($role): kept"
  else
    tmp="$(mktemp "$dir/.new.XXXXXX")"
    printf '%s:%s' "$name" "$(head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n')" > "$tmp"
    cut -d: -f2- < "$tmp" | tr -d '\n' | rpcauth_line "$name" "$role" > "$tmp.rpcauth"
    mv "$tmp.rpcauth" "$auth"
    mv "$tmp" "$cred"
    echo "rpc-credentials.sh: $name ($role): new password"
  fi
  chmod "$cred_mode" "$cred"
  [ -z "$cred_group" ] || chgrp "$cred_group" "$cred"
  chmod 0600 "$auth"
  line="$(cat "$auth")"
  [[ "$line" =~ ^[a-z][a-z0-9_-]*:(read|mining|wallet|admin):[0-9a-f]{32}\$[0-9a-f]{64}$ ]] || die "$auth is not an rpcauth line"
  lines+=("$line")
done

# Services that are no longer on this machine lose their credentials.
for f in "$dir"/*.rpcauth; do
  [ -e "$f" ] || continue
  name="$(basename "$f" .rpcauth)"
  if [ -z "${wanted[$name]-}" ]; then
    rm -f "$f" "$dir/$name"
    echo "rpc-credentials.sh: $name: removed (not a client on this machine any more)"
  fi
done

# The node's settings: the hashed lines first (top-level keys come before any [table]), then the rest.
tmp="$(mktemp "$(dirname "$conf_out")/.lataris-conf.XXXXXX")"
{
  echo "# Written by contrib/deploy/rpc-credentials.sh: the services' RPC users, as salted HMAC-SHA256"
  echo "# hashes (their passwords are in their own credential files, never here)."
  if [ ${#lines[@]} -gt 0 ]; then
    printf 'rpcauth = ['
    sep=""
    for l in "${lines[@]}"; do printf '%s\n  "%s"' "$sep" "$l"; sep=","; done
    printf '\n]\n'
  else
    echo "# (no service on this machine calls the node)"
  fi
  echo
  cat "$conf_in"
} > "$tmp"
chmod "$conf_mode" "$tmp"
[ -z "$conf_group" ] || chgrp "$conf_group" "$tmp"
mv "$tmp" "$conf_out"
