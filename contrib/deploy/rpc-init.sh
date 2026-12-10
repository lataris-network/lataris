#!/bin/sh
# One-shot container (docker-compose.yml, service rpc-init): an RPC user of its own, with the least role
# that works, for each client of the node, so no client gets the node's admin cookie (which stays in the
# node's volume). Run with NAME:ROLE arguments (explorer:read walletd:wallet miner:mining). For each:
#   /rpc/NAME/node-rpc     "NAME:<password>", the form a client reads with --node-cookie; the volume
#                          rpc-NAME, which only this container and that client mount
#   /rpc-auth/NAME.rpcauth the node's hashed line (lataris-cli rpcauth: a salted HMAC-SHA256, no password)
# and /nodeconf/lataris.toml: those hashed lines, then the operator's settings (/etc/lataris/in.toml), which
# the node reads with --conf. A user that exists with the same role keeps its password; a new one or a
# changed role draws one. No password is printed or put on a command line. (RPC_INIT_ROOT, prefixed to
# every path, and LATARIS_CLI are for the kit's check.)
set -eu
umask 077
R="${RPC_INIT_ROOT:-}"
CLI="${LATARIS_CLI:-lataris-cli}"
IN="$R/etc/lataris/in.toml"
OUT="$R/nodeconf/lataris.toml"
die() { echo "rpc-init: $*" >&2; exit 1; }
[ -f "$IN" ] || die "no settings file $IN"
! grep -qE '^[[:space:]]*rpcauth[[:space:]]*=' "$IN" || die "$IN sets rpcauth itself: remove it (the users are made here)"
[ $# -gt 0 ] || die "usage: rpc-init NAME:ROLE..."

lines=""
for c in "$@"; do
  name="${c%%:*}" role="${c#*:}"
  case "$name" in ''|*[!a-z0-9_-]*) die "bad user name in $c" ;; esac
  case "$role" in read|mining|wallet) ;; *) die "$c: the role is read, mining or wallet" ;; esac
  cred="$R/rpc/$name/node-rpc" auth="$R/rpc-auth/$name.rpcauth"
  [ -d "$R/rpc/$name" ] || die "no volume mounted at /rpc/$name"
  if [ -s "$cred" ] && [ -s "$auth" ] && grep -q "^$name:$role:" "$auth"; then
    echo "rpc-init: $name ($role): kept"
  else
    text="$("$CLI" rpcauth "$name" "$role")" || die "lataris-cli rpcauth failed"
    # The password is the line after the one that labels it; the hashed line follows --rpcauth=.
    pw="$(printf '%s\n' "$text" | awk 'take { print; exit } /^# Password/ { take = 1 }')"
    line="$(printf '%s\n' "$text" | sed -n 's/^--rpcauth=//p')"
    printf '%s' "$pw" | grep -qxE '[0-9a-f]{64}' || die "lataris-cli rpcauth printed no password"
    printf '%s' "$line" | grep -qxE "$name:$role:[0-9a-f]{32}\\\$[0-9a-f]{64}" || die "lataris-cli rpcauth printed no rpcauth line"
    printf '%s:%s' "$name" "$pw" > "$cred.new"
    printf '%s\n' "$line" > "$auth.new"
    mv -f "$auth.new" "$auth"
    mv -f "$cred.new" "$cred"
    echo "rpc-init: $name ($role): new password"
  fi
  lines="$lines  \"$(cat "$auth")\",
"
done

{
  echo "# Written by rpc-init (contrib/deploy/rpc-init.sh): the clients' RPC users, as salted hashes, then"
  echo "# the operator's settings."
  printf 'rpcauth = [\n%s]\n\n' "$lines"
  cat "$IN"
} > "$OUT.new"
mv -f "$OUT.new" "$OUT"
echo "rpc-init: the node's settings are in $OUT"
