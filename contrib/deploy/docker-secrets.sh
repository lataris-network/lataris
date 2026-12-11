#!/usr/bin/env bash
# The Docker variant's secrets, in the directory roles.compose.yml mounts them from (LTR_SECRETS_DIR).
# provision.sh runs it as root; the staging rehearsal (staging/staging.sh) as its user, --unprivileged.
#
#   docker-secrets.sh --rendered DIR --sec DIR [--metrics-password-file F] [--smtp-password-file F]
#                     [--client NAME:ROLE]... [--unprivileged]
#
# --rendered is the machine's output of render.sh --target docker; its roles decide what is written:
#   SEC/                    0700, root
#   SEC/caddy.env           the metrics password's bcrypt hash; read by the docker compose command (root), 0600
#   SEC/metrics.password    Prometheus' copy of it (status machine), root:65534 0640 (Prometheus runs as nobody)
#   SEC/alertmanager.yml    with the SMTP password (status machine), root:65534 0640 (Alertmanager, nobody)
#   SEC/node.toml           the services' node's settings with the hashed RPC users, root:10001 0640
#   SEC/rpc/NAME            each client's own "NAME:<password>", root:10001 0640, mounted into that client only
#   SEC/rpc/NAME.rpcauth    the hashed lines (rpc-credentials.sh), root, 0600, never mounted
# 10001 is the runtime image's user (contrib/deploy/Dockerfile), 65534 the Prometheus images' "nobody".
# The clients follow the roles: explorer (read), walletd (wallet) with the faucet, miner (mining) with the
# faucet when MINER_THREADS is not 0, pool (mining); --client adds one (the rehearsal's shop).
# --unprivileged (no root, so no chown): what a container reads is 0644 instead, inside SEC (0700, which
# a bind mount does not need to traverse), except node.toml: 0640 in this user's own group, which the node's
# container joins (LTR_SECRETS_GID, as staging.sh sets it); nothing else changes.
set -euo pipefail
kit="$(cd "$(dirname "$0")" && pwd)"
rendered="" sec="" metrics_pw_file="" smtp_pw_file="" unprivileged=0
extra=()
die() { echo "docker-secrets.sh: $*" >&2; exit 2; }
while [ $# -gt 0 ]; do
  case "$1" in
    --rendered) rendered="${2:?}"; shift 2 ;;
    --sec) sec="${2:?}"; shift 2 ;;
    --metrics-password-file) metrics_pw_file="${2:?}"; shift 2 ;;
    --smtp-password-file) smtp_pw_file="${2:?}"; shift 2 ;;
    --client) extra+=("${2:?}"); shift 2 ;;
    --unprivileged) unprivileged=1; shift ;;
    -h|--help) sed -n '2,20p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) die "unknown argument $1 (--help)" ;;
  esac
done
[ -n "$rendered" ] && [ -f "$rendered/machine.env" ] && [ -f "$rendered/roles" ] || die "--rendered needs a machine's directory from render.sh"
[ -n "$sec" ] || die "--sec DIR is needed"
grep -qx 'TARGET=docker' "$rendered/machine.env" || die "$rendered was not rendered with --target docker"
if [ "$unprivileged" = 0 ] && [ "$(id -u)" != 0 ]; then die "run as root, or with --unprivileged"; fi
mapfile -t roles < "$rendered/roles"
has() { [[ " ${roles[*]} " == *" $1 "* ]]; }
setting() { sed -n "s/^$1=//p" "$rendered/machine.env" | tail -1; }

umask 077
install -d -m 0700 "$sec"
chmod 0700 "$sec"

# put FILE UID:GID: what one container reads (0640 to its group; 0644 unprivileged).
put() {
  if [ "$unprivileged" = 1 ]; then chmod 0644 "$1"; else chown "$2" "$1"; chmod 0640 "$1"; fi
}

# Caddy's metrics hash: read by the compose command itself (env_file), never mounted.
if [ "$(setting METRICS)" = yes ]; then
  [ -n "$metrics_pw_file" ] && [ -s "$metrics_pw_file" ] || die "MONITOR_SOURCES is set: give --metrics-password-file"
  hash="$(tr -d '\r\n' < "$metrics_pw_file" | docker run --rm -i "${CADDY_IMAGE:-caddy:2.11-alpine@sha256:003a97808e781aa9f7e75cc2f43d34d461099031faf5e20faefb9f61126836f0}" caddy hash-password)"
  [[ "$hash" =~ ^\$2[aby]\$[0-9]{2}\$[./A-Za-z0-9]{53}$ ]] || die "caddy hash-password gave no bcrypt hash"
  printf "LTR_METRICS_HASH='%s'\n" "$hash" > "$sec/caddy.env"
  tr -d '\r\n' < "$metrics_pw_file" > "$sec/metrics.password"
else
  : > "$sec/caddy.env"
  [ -e "$sec/metrics.password" ] || : > "$sec/metrics.password"
fi
chmod 0600 "$sec/caddy.env"
put "$sec/metrics.password" 0:65534

if has status; then
  am="$(mktemp "$sec/.alertmanager.XXXXXX")"
  cp "$rendered/etc/prometheus/alertmanager.yml" "$am"
  if grep -q 'auth_password: "@SMTP_PASSWORD@"' "$am"; then
    [ -n "$smtp_pw_file" ] && [ -s "$smtp_pw_file" ] || { rm -f "$am"; die "ALERT_SMTP_USER is set: give --smtp-password-file"; }
    pw="$(tr -d '\r\n' < "$smtp_pw_file")"
    case "$pw" in *'"'* | *\\*) rm -f "$am"; die "the SMTP password may not contain a double quote or a backslash" ;; esac
    PW="$pw" python3 -I -c 'import os,sys; p=sys.argv[1]; s=open(p).read().replace("@SMTP_PASSWORD@", os.environ["PW"]); open(p,"w").write(s)' "$am"
  fi
  mv "$am" "$sec/alertmanager.yml"
  put "$sec/alertmanager.yml" 0:65534
fi

# The services' node and its clients: each client's own password, the node only the hashes.
clients=()
has explorer && clients+=(explorer:read explorer-wallet:wallet)
has faucet && clients+=(walletd:wallet)
if has faucet && [ "$(setting MINER_THREADS)" != 0 ]; then clients+=(miner:mining); fi
has pool && clients+=(pool:mining)
clients+=("${extra[@]}")
if [ -f "$rendered/etc/lataris/lataris.toml" ]; then
  if [ "$unprivileged" = 1 ]; then
    # The node's settings stay 0640, in this user's own group, which the node's container is given
    # (roles.compose.yml, LTR_SECRETS_GID): latarisd warns about a credentials file every user may read.
    "$kit/rpc-credentials.sh" --dir "$sec/rpc" --conf-in "$rendered/etc/lataris/lataris.toml" --conf-out "$sec/node.toml" \
      --cred-mode 0644 --conf-mode 0640 --conf-group "$(id -g)" "${clients[@]}"
  else
    "$kit/rpc-credentials.sh" --dir "$sec/rpc" --conf-in "$rendered/etc/lataris/lataris.toml" --conf-out "$sec/node.toml" \
      --cred-mode 0640 --cred-group 10001 --conf-mode 0640 --conf-group 10001 "${clients[@]}"
  fi
else
  # No explorer, faucet or pool here: no node of the services, no clients.
  rm -rf "$sec/rpc" "$sec/node.toml"
fi
echo "docker-secrets.sh: $sec written ($(cd "$sec" && find . -type f ! -name '*.rpcauth' ! -name '.*' | sed 's#^\./##' | LC_ALL=C sort | tr '\n' ' '))"
