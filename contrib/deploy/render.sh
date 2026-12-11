#!/usr/bin/env bash
# Render each machine's configuration from the one settings file (contrib/deploy/README.md).
#
#   contrib/deploy/render.sh [--env FILE] [--out DIR] [--target native|docker] [MACHINE...]
#
# --env     the settings file (default contrib/deploy/site.env)
# --out     where to write (default contrib/deploy/out); each machine gets DIR/<machine>/, replaced whole
# --target  native (systemd units, the default) or docker (contrib/deploy/roles.compose.yml)
# MACHINE   machines to render, by name (the first role of each MACHINES item); default: every one
#
# The templates are in contrib/deploy/templates. They are filled in with envsubst, given the exact list
# of variables below, so any other "$" in them (Caddy's {$VAR}, Prometheus' {{ $labels }}) stays as it
# is. A machine's output mirrors where provision.sh installs it: etc/caddy/Caddyfile, etc/nftables.conf,
# etc/lataris/…, etc/prometheus/…, plus `roles` (one per line) and, for docker, compose.env.
# Nothing secret is rendered: passwords are drawn on the servers.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
templates="$here/templates"
env_file="$here/site.env"
out="$here/out"
target=native
machines_wanted=()

die() { echo "render.sh: $*" >&2; exit 2; }

while [ $# -gt 0 ]; do
  case "$1" in
    --env) [ $# -ge 2 ] || die "--env needs a file"; env_file="$2"; shift 2 ;;
    --out) [ $# -ge 2 ] || die "--out needs a directory"; out="$2"; shift 2 ;;
    --target) [ $# -ge 2 ] || die "--target needs native or docker"; target="$2"; shift 2 ;;
    -h|--help) sed -n '2,16p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    -*) die "unknown option $1" ;;
    *) machines_wanted+=("$1"); shift ;;
  esac
done
case "$target" in native|docker) ;; *) die "--target is native or docker, not $target" ;; esac
command -v envsubst >/dev/null || die "envsubst is needed (Debian: apt install gettext-base)"
[ -f "$env_file" ] || die "no settings file $env_file"

# --- The settings: KEY=value lines, read as data (never executed). ------------------------------
# Only these keys are accepted. Each one is exported to envsubst and the commands below, so a key the
# kit does not know (PATH, LD_PRELOAD, BASH_ENV, …) is refused rather than passed on.
known_keys=" ACME_CA ACME_EMAIL ADMIN_SOURCES ALERT_DISK_PERCENT ALERT_EMAIL_FROM ALERT_EMAIL_TO
  ALERT_FAUCET_MIN_PAYOUTS ALERT_MIN_PEERS ALERT_NO_BLOCK_MINUTES ALERT_SMTP_HOST ALERT_SMTP_USER
  BACKUP_AGE_RECIPIENT BACKUP_KEEP DOCKER_CADDY_IP DOCKER_PROJECT DOCKER_SECRETS_DIR DOCKER_SUBNET DOMAIN
  EXPLORER_HOST EXTRA_ADDNODE EXTRA_CADDY FAUCET_AMOUNT FAUCET_HOST FAUCET_HOURLY_BUDGET FAUCET_POW_BITS
  MACHINES MINER_THREADS MONITOR_SOURCES NETWORK OPERATOR_CONTACT OPERATOR_NAME POOL_ADDRESS POOL_FEE_BPS
  POOL_HOST SEED1_HOST SEED2_HOST SEED3_HOST SSH_PORT STATUS_HOST WALLET_HOST WEBSITE_HOST WWW_HOST "
known_keys="${known_keys//$'\n'/ }"
declare -A S=()
lineno=0
while IFS= read -r line || [ -n "$line" ]; do
  lineno=$((lineno + 1))
  line="${line%$'\r'}"
  case "$line" in ''|'#'*) continue ;; esac
  [[ "$line" =~ ^([A-Z][A-Z0-9_]*)=(.*)$ ]] || die "$env_file:$lineno: not KEY=value: $line"
  key="${BASH_REMATCH[1]}"; val="${BASH_REMATCH[2]}"
  [[ "$known_keys" == *" $key "* ]] || die "$env_file:$lineno: unknown setting $key (contrib/deploy/README.md lists the settings)"
  if [[ "$val" =~ ^\"(.*)\"$ ]]; then val="${BASH_REMATCH[1]}"; fi
  [[ "$val" != *'$'* && "$val" != *'`'* ]] || die "$env_file:$lineno: \$ and \` are not allowed in values"
  S[$key]="$val"
done < "$env_file"

get() { printf '%s' "${S[$1]-}"; }
need() { [ -n "${S[$1]-}" ] || die "$env_file: $1 is empty${2:+ ($2)}"; }

host_re='^([a-z0-9]([a-z0-9-]*[a-z0-9])?\.)+[a-z][a-z0-9-]*[a-z0-9]$'
for k in DOMAIN WEBSITE_HOST WWW_HOST EXPLORER_HOST WALLET_HOST FAUCET_HOST STATUS_HOST POOL_HOST \
         SEED1_HOST SEED2_HOST SEED3_HOST; do
  need "$k"
  [[ "$(get "$k")" =~ $host_re ]] || die "$k=$(get "$k") is not a host name (lower case, with a dot)"
done
for k in SSH_PORT FAUCET_AMOUNT FAUCET_HOURLY_BUDGET FAUCET_POW_BITS MINER_THREADS POOL_FEE_BPS ALERT_NO_BLOCK_MINUTES \
         ALERT_MIN_PEERS ALERT_DISK_PERCENT ALERT_FAUCET_MIN_PAYOUTS BACKUP_KEEP; do
  need "$k"
  [[ "$(get "$k")" =~ ^[0-9]+(\.[0-9]+)?$ ]] || die "$k=$(get "$k") is not a number"
done
need NETWORK
case "$(get NETWORK)" in
  devnet) port_base=474 ;;
  regtest) port_base=475 ;;
  main) die "NETWORK=main: the main network is not deployed from this kit (docs/LAUNCH.md)" ;;
  *) die "NETWORK is devnet (the public testnet) or regtest (the staging rehearsal)" ;;
esac
[ "$target" = docker ] || [ "$(get NETWORK)" = devnet ] || die "the native units run devnet only; regtest is for --target docker"
# The Docker variant's Compose project (its containers', volumes' and network's prefix): "lataris" unless
# the settings name another (the staging rehearsal does, so it never meets a real deployment's volumes).
compose_project="$(get DOCKER_PROJECT)"; compose_project="${compose_project:-lataris}"
[[ "$compose_project" =~ ^[a-z0-9][a-z0-9_-]*$ ]] || die "DOCKER_PROJECT=$compose_project: lower-case letters, digits, - and _"
need MACHINES
need OPERATOR_NAME
[[ "$(get OPERATOR_NAME)" != *'"'* && "$(get OPERATOR_CONTACT)" != *'"'* ]] || die "OPERATOR_* may not contain \""
if [ "$(get ACME_CA)" != internal ]; then
  need ACME_EMAIL "the certificate authority's contact address"
fi

# Address lists (MONITOR_SOURCES, ADMIN_SOURCES): IPv4 or IPv6 addresses or networks, comma-separated.
# sources KEY: sets src4 and src6.
sources() {
  local a items
  src4=(); src6=()
  IFS=',' read -r -a items <<< "$(get "$1")"
  for a in "${items[@]}"; do
    [ -n "$a" ] || continue
    if [[ "$a" =~ ^[0-9]{1,3}(\.[0-9]{1,3}){3}(/[0-9]{1,2})?$ ]]; then src4+=("$a")
    elif [[ "$a" =~ ^[0-9a-fA-F:]+(/[0-9]{1,3})?$ && "$a" == *:* ]]; then src6+=("$a")
    else die "$1: $a is not an IP address or network"; fi
  done
}
sources MONITOR_SOURCES; mon4=("${src4[@]}"); mon6=("${src6[@]}")
monitoring=$(( ${#mon4[@]} + ${#mon6[@]} ))
# SSH only from these when set; from anywhere (rate-limited) when empty.
sources ADMIN_SOURCES; adm4=("${src4[@]}"); adm6=("${src6[@]}")

# --- Machines and roles. -------------------------------------------------------------------------
all_roles=(seed1 seed2 seed3 explorer faucet pool website status)
declare -A role_machine=() machine_roles=()
machine_order=()
IFS=',' read -r -a items <<< "$(get MACHINES)"
for item in "${items[@]}"; do
  [ -n "$item" ] || die "MACHINES has an empty item"
  IFS='+' read -r -a rs <<< "$item"
  name="${rs[0]}"
  for r in "${rs[@]}"; do
    # The documentation site and its role are gone: the documentation is in the public repository.
    [ "$r" != docs ] || die "MACHINES: there is no docs role any more (the documentation lives in the public repository): remove it"
    [[ " ${all_roles[*]} " == *" $r "* ]] || die "MACHINES: unknown role $r (roles: ${all_roles[*]})"
    [ -z "${role_machine[$r]-}" ] || die "MACHINES: role $r is on two machines"
    role_machine[$r]="$name"
  done
  machine_roles[$name]="${rs[*]}"
  machine_order+=("$name")
done
[ -n "${role_machine[status]-}" ] || die "MACHINES: the status role must be on a machine (it runs the monitoring)"

has_role() { [[ " ${machine_roles[$1]} " == *" $2 "* ]]; }
role_host() {
  case "$1" in
    seed1) get SEED1_HOST ;; seed2) get SEED2_HOST ;; seed3) get SEED3_HOST ;;
    explorer) get EXPLORER_HOST ;; faucet) get FAUCET_HOST ;; pool) get POOL_HOST ;;
    website) get WEBSITE_HOST ;; status) get STATUS_HOST ;;
  esac
}
machine_host() { local -a rs; read -r -a rs <<< "${machine_roles[$1]}"; role_host "${rs[0]}"; }
machine_has_seed() { has_role "$1" seed1 || has_role "$1" seed2 || has_role "$1" seed3; }
machine_has_node() { machine_has_seed "$1" || has_role "$1" explorer || has_role "$1" faucet || has_role "$1" pool; }

if [ ${#machines_wanted[@]} -eq 0 ]; then machines_wanted=("${machine_order[@]}"); fi
for m in "${machines_wanted[@]}"; do [ -n "${machine_roles[$m]-}" ] || die "no machine named $m in MACHINES"; done

# --- Values every machine shares. ------------------------------------------------------------------
# Only the known keys reach the environment (the file's keys were checked against them above).
for k in $known_keys; do
  if [ -n "${S[$k]+set}" ]; then export "$k=${S[$k]}"; fi
done
export RPC_PORT="${port_base}32" P2P_PORT="${port_base}33" WALLET_PORT="${port_base}34"
export EXPLORER_PORT="${port_base}35" METRICS_PORT="${port_base}36" FAUCET_PORT="${port_base}37"
export POS_PORT="${port_base}38" POOL_PORT="${port_base}50" POOL_STATS_PORT="${port_base}51"
export POOL_STATS_PROXY_PORT="${port_base}52"
if [ -n "$(get OPERATOR_CONTACT)" ]; then
  OPERATOR="$(get OPERATOR_NAME) <$(get OPERATOR_CONTACT)>"
else
  OPERATOR="$(get OPERATOR_NAME)"
fi
export OPERATOR
global=""
case "$(get ACME_CA)" in
  # Caddy's own CA (the staging rehearsal); clients get its root by hand, not from the system store.
  internal) global+=$'\tlocal_certs\n\tskip_install_trust\n' ;;
  '') ;;
  https://*) global+=$'\tacme_ca '"$(get ACME_CA)"$'\n' ;;
  *) die "ACME_CA is empty, internal, or an https:// ACME directory" ;;
esac
[ -z "$(get ACME_EMAIL)" ] || global+=$'\temail '"$(get ACME_EMAIL)"$'\n'
export CADDY_GLOBAL="${global%$'\n'}"
# Caddy's admin API: a Unix socket, mode 0600, owned by Caddy's user. Natively in /run/caddy (the unit's
# RuntimeDirectory, systemd/caddy-lataris.conf); in the Docker variant on the container's /tmp (its root
# file system is read-only).
if [ "$target" = native ]; then CADDY_ADMIN='unix//run/caddy/admin.sock|0600'; else CADDY_ADMIN='unix//tmp/caddy-admin.sock|0600'; fi
export CADDY_ADMIN
export MONITOR_SOURCES_SPACED="${mon4[*]} ${mon6[*]}"
# "a, b, c" from a list.
joined() { local IFS=,; local s="$*"; printf '%s' "${s//,/, }"; }
# nft_set ADDRESS…: the body of an nftables address set holding them (nothing when none).
nft_set() { [ $# -eq 0 ] || printf '\t\tflags interval\n\t\telements = { %s }' "$(joined "$@")"; }
NFT_MONITOR4="$(nft_set "${mon4[@]}")" NFT_MONITOR6="$(nft_set "${mon6[@]}")"
NFT_ADMIN4="$(nft_set "${adm4[@]}")" NFT_ADMIN6="$(nft_set "${adm6[@]}")"
if [ $(( ${#adm4[@]} + ${#adm6[@]} )) -gt 0 ]; then
  NFT_SSH_RULES=$'\t\t# SSH, only from ADMIN_SOURCES, rate-limited per source.\n'
  NFT_SSH_RULES+=$'\t\tip saddr @admin4 tcp dport '"$SSH_PORT"$' ct state new jump limit_new\n'
  NFT_SSH_RULES+=$'\t\tip6 saddr @admin6 tcp dport '"$SSH_PORT"' ct state new jump limit_new'
else
  NFT_SSH_RULES=$'\t\t# SSH, from anywhere (ADMIN_SOURCES is empty), rate-limited per source.\n'
  NFT_SSH_RULES+=$'\t\ttcp dport '"$SSH_PORT"' ct state new jump limit_new'
fi
export NFT_MONITOR4 NFT_MONITOR6 NFT_ADMIN4 NFT_ADMIN6 NFT_SSH_RULES

# The variables templates may use (envsubst replaces these and nothing else).
VARS=(MACHINE MACHINE_ROLES MACHINE_HOST DOMAIN NETWORK WEBSITE_HOST WWW_HOST EXPLORER_HOST WALLET_HOST
      WALLET_ROOT EXPLORER_WALLET_SETTINGS
      FAUCET_HOST STATUS_HOST POOL_HOST SEED_HOST OPERATOR SSH_PORT ACME_EMAIL CADDY_GLOBAL CADDY_ADMIN
      RPC_PORT P2P_PORT WALLET_PORT EXPLORER_PORT METRICS_PORT FAUCET_PORT POS_PORT POOL_PORT POOL_STATS_PORT
      FAUCET_AMOUNT FAUCET_HOURLY_BUDGET FAUCET_POW_BITS POOL_ADDRESS POOL_FEE_BPS
      ALERT_NO_BLOCK_MINUTES ALERT_MIN_PEERS ALERT_DISK_PERCENT ALERT_FAUCET_MIN_PAYOUTS
      BACKUP_AGE_RECIPIENT BACKUP_KEEP TRUSTED_PROXIES
      WEBSITE_ROOT STATUS_ROOT EXPLORER_UPSTREAM FAUCET_UPSTREAM POOL_STATS_UPSTREAM
      NODE_EXPORTER_UPSTREAM NODE_METRICS_UPSTREAM PROMETHEUS_UPSTREAM ALERTMANAGER_UPSTREAM PROM_CONFIG_DIR
      MONITOR_SOURCES_SPACED METRICS_HANDLES NFT_MONITOR4 NFT_MONITOR6 NFT_ADMIN4 NFT_ADMIN6 NFT_SSH_RULES
      NFT_ROLE_RULES NFT_FORWARD_POLICY
      NFT_FORWARD_NOTE NODE_P2P_SETTINGS NODE_ADDNODE PROBE_TARGETS PROM_REMOTE_JOBS AM_OPERATOR_CONFIG)
# shellcheck disable=SC2016 # envsubst's list of names: "${NAME}" literally
shell_format="$(printf '${%s} ' "${VARS[@]}")"

# render TEMPLATE DEST: fill in TEMPLATE, refusing a ${NAME} the list above does not know.
render() {
  local src="$templates/$1" dest="$2"
  [ -f "$src" ] || die "no template $src"
  mkdir -p "$(dirname "$dest")"
  envsubst "$shell_format" < "$src" > "$dest"
  if grep -nE '\$\{[A-Z_][A-Z0-9_]*\}' "$dest" >&2; then die "$1: a variable above is not in render.sh's list"; fi
}

seed_hosts=()
for s in seed1 seed2 seed3; do [ -z "${role_machine[$s]-}" ] || seed_hosts+=("$(role_host "$s")"); done

# node_toml MACHINE seed|node DEST: latarisd's settings. Both keep the seeds connected (addnode, by
# name: every name must resolve when the node starts, so the DNS records come first); a seed leaves
# out its own name and listens publicly.
node_toml() {
  local m="$1" variant="$2" dest="$3" peers=() h r own=()
  for r in seed1 seed2 seed3; do
    if has_role "$m" "$r"; then own+=("$(role_host "$r")"); fi
  done
  for h in "${seed_hosts[@]}"; do
    if [ "$variant" = seed ] && [[ " ${own[*]} " == *" $h "* ]]; then continue; fi
    peers+=("\"$h:$P2P_PORT\"")
  done
  if [ -n "$(get EXTRA_ADDNODE)" ]; then
    local extra p
    IFS=',' read -r -a extra <<< "$(get EXTRA_ADDNODE)"
    for p in "${extra[@]}"; do peers+=("\"$p\""); done
  fi
  NODE_ADDNODE="$(joined "${peers[@]}")"; export NODE_ADDNODE
  if [ "$variant" = seed ]; then
    export NODE_P2P_SETTINGS="# A seed: P2P on every IPv4 address, so other nodes can connect (the firewall opens $P2P_PORT).
p2pbind = \"0.0.0.0\"
# 200 inbound and outbound connections in all (the default is 125), with nofile limits to match (the unit's
# LimitNOFILE, the container's ulimit). More capacity comes from relays anyone can run (README, \"Run a
# listening node\"), not from a larger number here until the seed's memory at that number is measured
# (contrib/deploy/staging/seed-memory.sh, 4 GB).
maxconnections = 200
# Compact block filters, which light clients and the web wallet's successors fetch (SPEC [P2P-20]).
blockfilterindex = true"
  else
    export NODE_P2P_SETTINGS="# Not a seed: the node connects out and takes no inbound connection at all. A node that holds a
# service's credentials (explorer, faucet, pool) is not reachable from the internet.
nolisten = true
blockfilterindex = true"
  fi
  render lataris/node.toml "$dest"
}

# --- One machine. -------------------------------------------------------------------------------------
render_machine() {
  local m="$1" dir="$out/$1" r roles_list h
  roles_list="${machine_roles[$m]}"
  export MACHINE="$m" MACHINE_ROLES="${roles_list// /, }" MACHINE_HOST
  MACHINE_HOST="$(machine_host "$m")"
  rm -rf "$dir"; mkdir -p "$dir"
  tr ' ' '\n' <<< "$roles_list" > "$dir/roles"
  # What provision.sh needs to know about this machine (data, read as KEY=value).
  {
    echo "MACHINE=$m"
    echo "MACHINE_HOST=$MACHINE_HOST"
    echo "TARGET=$target"
    echo "NETWORK=$NETWORK"
    echo "SSH_PORT=$SSH_PORT"
    echo "ADMIN_SOURCES=$(joined "${adm4[@]}" "${adm6[@]}" | tr -d ' ')"
    echo "METRICS=$([ "$monitoring" -gt 0 ] && echo yes || echo no)"
    echo "ACME_CA=$(get ACME_CA)"
    echo "MINER_THREADS=$(get MINER_THREADS)"
    echo "ALERT_SMTP_USER=$(get ALERT_SMTP_USER)"
  } > "$dir/machine.env"

  if has_role "$m" pool; then need POOL_ADDRESS "the pool's payout address, needed by machine $m"; fi

  # Where things are, by target.
  local node_svc=node
  if machine_has_seed "$m"; then node_svc=seed; fi
  if [ "$target" = native ]; then
    export WEBSITE_ROOT=/srv/lataris/website STATUS_ROOT=/var/lib/lataris-status/public WALLET_ROOT=/srv/lataris/wallet
    # Where the explorer finds the credential it broadcasts with (systemd's LoadCredential) and the country file.
    export EXPLORER_WALLET_SETTINGS="# The wallet service for web wallets (docs/EXPLORER.md): broadcasting with a node credential of role wallet
# (the explorer's own has the role read), and the language hint's country file (lataris-region-refresh.timer).
LTR_EXPLORER_WALLET_API=true
LTR_EXPLORER_WALLET_NODE_COOKIE=/run/credentials/lataris-explorer.service/node-rpc-wallet
LTR_EXPLORER_REGION_DB=/var/lib/lataris-region/country.mmdb"
    export EXPLORER_UPSTREAM="127.0.0.1:$EXPLORER_PORT" FAUCET_UPSTREAM="127.0.0.1:$FAUCET_PORT"
    export POOL_STATS_UPSTREAM="127.0.0.1:$POOL_STATS_PORT" NODE_EXPORTER_UPSTREAM=127.0.0.1:9100
    export NODE_METRICS_UPSTREAM="127.0.0.1:$METRICS_PORT" PROMETHEUS_UPSTREAM=127.0.0.1:9090
    export ALERTMANAGER_UPSTREAM=127.0.0.1:9093 PROM_CONFIG_DIR=/etc/prometheus
    export TRUSTED_PROXIES="127.0.0.1,::1" NFT_FORWARD_POLICY=drop
    export NFT_FORWARD_NOTE="Nothing is routed through this machine."
  else
    export WEBSITE_ROOT=/srv/website STATUS_ROOT=/srv/status WALLET_ROOT=/srv/wallet
    export EXPLORER_WALLET_SETTINGS="# The wallet service for web wallets (docs/EXPLORER.md): broadcasting with a node credential of role wallet
# (the explorer's own has the role read), and the language hint's country file (the region-refresh container).
LTR_EXPLORER_WALLET_API=true
LTR_EXPLORER_WALLET_NODE_COOKIE=/run/secrets/node-rpc-wallet
LTR_EXPLORER_REGION_DB=/region/country.mmdb"
    export EXPLORER_UPSTREAM="explorer:$EXPLORER_PORT" FAUCET_UPSTREAM="faucet:$FAUCET_PORT"
    # The pool-stats relay shares the pool's network namespace (roles.compose.yml), so it has no name of
    # its own on the network: its port is reached under the pool's name.
    export POOL_STATS_UPSTREAM="pool:$POOL_STATS_PROXY_PORT" NODE_EXPORTER_UPSTREAM=node-exporter:9100
    # A node's metrics through its relay (seed-metrics, node-metrics): the node itself is on the back
    # network only, which Caddy and Prometheus are not on, so they never reach its RPC port.
    export NODE_METRICS_UPSTREAM="$node_svc-metrics:$METRICS_PORT" PROMETHEUS_UPSTREAM=localhost:9090
    export ALERTMANAGER_UPSTREAM=alertmanager:9093 PROM_CONFIG_DIR=/etc/prometheus
    TRUSTED_PROXIES="$(get DOCKER_CADDY_IP)"; export TRUSTED_PROXIES NFT_FORWARD_POLICY=accept
    export NFT_FORWARD_NOTE="Docker routes to its containers through here and keeps its own rules: not filtered here."
    [ -n "$(get DOCKER_CADDY_IP)" ] || die "DOCKER_CADDY_IP is empty"
  fi

  # Caddy: the global part, then each role's site, then the metrics site.
  render caddy/Caddyfile "$dir/etc/caddy/Caddyfile"
  local -a rs; read -r -a rs <<< "$roles_list"
  for r in "${rs[@]}"; do
    case "$r" in
      seed1|seed2|seed3) export SEED_HOST; SEED_HOST="$(role_host "$r")"; render caddy/sites/seed.caddy "$dir/site.tmp" ;;
      *) render "caddy/sites/$r.caddy" "$dir/site.tmp" ;;
    esac
    cat "$dir/site.tmp" >> "$dir/etc/caddy/Caddyfile"; rm -f "$dir/site.tmp"
    # The explorer machine also serves the web wallet: its page, and the wallet service on its own origin.
    if [ "$r" = explorer ]; then
      render caddy/sites/wallet.caddy "$dir/site.tmp"
      cat "$dir/site.tmp" >> "$dir/etc/caddy/Caddyfile"; rm -f "$dir/site.tmp"
    fi
  done
  if [ -n "$(get EXTRA_CADDY)" ]; then
    [ -f "$here/$(get EXTRA_CADDY)" ] || die "EXTRA_CADDY: no file $here/$(get EXTRA_CADDY)"
    { echo; envsubst "$shell_format" < "$here/$(get EXTRA_CADDY)"; } >> "$dir/etc/caddy/Caddyfile"
  fi
  if [ "$monitoring" -gt 0 ] && ! has_role "$m" status; then
    METRICS_HANDLES=""
    if machine_has_node "$m"; then
      METRICS_HANDLES+=$'\t\thandle /latarisd {\n\t\t\trewrite * /metrics\n\t\t\treverse_proxy '"$NODE_METRICS_UPSTREAM"$'\n\t\t}\n'
    fi
    if has_role "$m" pool; then
      METRICS_HANDLES+=$'\t\thandle /pool {\n\t\t\trewrite * /metrics\n\t\t\treverse_proxy '"$POOL_STATS_UPSTREAM"$' {\n\t\t\t\theader_up Host localhost\n\t\t\t}\n\t\t}\n'
    fi
    export METRICS_HANDLES="${METRICS_HANDLES%$'\n'}"
    render caddy/sites/metrics.caddy "$dir/site.tmp"
    cat "$dir/site.tmp" >> "$dir/etc/caddy/Caddyfile"; rm -f "$dir/site.tmp"
  fi

  # Firewall: SSH, Caddy and metrics for all; P2P on seeds; the pool's miner port.
  local rules=""
  if machine_has_seed "$m"; then
    rules+=$'\t\t# P2P for every node of the testnet (latarisd listens publicly on seeds only).\n\t\ttcp dport '"$P2P_PORT"$' ct state new jump limit_new\n'
  fi
  if has_role "$m" pool; then
    rules+=$'\t\t# The pool protocol for miners: plain TCP, no TLS (docs/POOL.md §10).\n\t\ttcp dport '"$POOL_PORT"$' ct state new jump limit_new\n'
  fi
  [ -n "$rules" ] || rules=$'\t\t# (no port of its own)\n'
  export NFT_ROLE_RULES="${rules%$'\n'}"
  render nftables.conf "$dir/etc/nftables.conf"

  # latarisd, where a role needs a node. Natively a machine runs one node: a seed's if it has a seed
  # role. The Docker variant runs the seed and the services' node as two containers, each with its own.
  if machine_has_node "$m"; then
    if [ "$target" = native ]; then
      if machine_has_seed "$m"; then node_toml "$m" seed "$dir/etc/lataris/lataris.toml"
      else node_toml "$m" node "$dir/etc/lataris/lataris.toml"; fi
    else
      if machine_has_seed "$m"; then node_toml "$m" seed "$dir/etc/lataris/seed.toml"; fi
      if has_role "$m" explorer || has_role "$m" faucet || has_role "$m" pool; then
        node_toml "$m" node "$dir/etc/lataris/lataris.toml"
      fi
    fi
    render lataris/backup.env "$dir/etc/lataris/backup.env"
  fi
  if has_role "$m" explorer; then render lataris/explorer.env "$dir/etc/lataris/explorer.env"; fi
  if has_role "$m" faucet; then render lataris/faucet.env "$dir/etc/lataris/faucet.env"; fi
  if has_role "$m" pool; then render lataris/pool.env "$dir/etc/lataris/pool.env"; fi

  if has_role "$m" status; then render_status "$m" "$dir"; fi

  if [ "$target" = docker ]; then
    local profiles=() pr
    for r in "${rs[@]}"; do
      case "$r" in seed1|seed2|seed3) pr=seed ;; *) pr="$r" ;; esac
      [[ " ${profiles[*]} " == *" $pr "* ]] || profiles+=("$pr")
    done
    if has_role "$m" faucet && [ "$(get MINER_THREADS)" != 0 ]; then profiles+=(miner); fi
    {
      echo "# docker compose --env-file <this file> -f contrib/deploy/roles.compose.yml up -d   (machine $m)"
      echo "COMPOSE_PROJECT_NAME=$compose_project"
      echo "COMPOSE_PROFILES=$(IFS=,; echo "${profiles[*]}")"
      echo "LTR_RENDERED=$(cd "$dir" && pwd)"
      echo "LTR_SECRETS_DIR=$(get DOCKER_SECRETS_DIR)"
      for k in NETWORK RPC_PORT P2P_PORT WALLET_PORT EXPLORER_PORT METRICS_PORT FAUCET_PORT POS_PORT POOL_PORT \
               POOL_STATS_PORT POOL_STATS_PROXY_PORT DOCKER_SUBNET DOCKER_CADDY_IP WEBSITE_HOST WWW_HOST \
               EXPLORER_HOST FAUCET_HOST STATUS_HOST POOL_HOST POOL_FEE_BPS MINER_THREADS; do
        echo "$k=${!k}"
      done
    } > "$dir/compose.env"
  fi
  echo "rendered $m ($target): ${MACHINE_ROLES} -> $dir"
}

# The status machine: the probe's targets, Prometheus' jobs, Alertmanager.
render_status() {
  local m="$1" dir="$2" targets=() r h jobs="" om oh node_targets="" lat_targets="" pool_targets=""
  for r in website explorer faucet pool seed1 seed2 seed3; do
    [ -n "${role_machine[$r]-}" ] || continue
    h="$(role_host "$r")"
    case "$r" in
      website) targets+=("{\"name\": \"Website\", \"kind\": \"http\", \"url\": \"https://$h/\"}") ;;
      explorer) targets+=("{\"name\": \"Explorer\", \"kind\": \"explorer\", \"url\": \"https://$h\"}"); targets+=("{\"name\": \"Web wallet\", \"kind\": \"http\", \"url\": \"https://$(get WALLET_HOST)/\"}") ;;
      faucet) targets+=("{\"name\": \"Faucet\", \"kind\": \"faucet\", \"url\": \"https://$h\"}") ;;
      pool) targets+=("{\"name\": \"Mining pool\", \"kind\": \"pool\", \"url\": \"https://$h\"}") ;;
      seed*) targets+=("{\"name\": \"Seed node ${r#seed}\", \"kind\": \"tcp\", \"url\": \"tcp://$h:$P2P_PORT\"}") ;;
    esac
  done
  export PROBE_TARGETS; PROBE_TARGETS="$(printf '    %s,\n' "${targets[@]}")"
  PROBE_TARGETS="${PROBE_TARGETS%,}"
  render status/status-probe.json "$dir/etc/lataris/status-probe.json"

  for om in "${machine_order[@]}"; do
    [ "$om" != "$m" ] || continue
    oh="$(machine_host "$om")"
    node_targets+="      - targets: [\"$oh:9443\"]
        labels: { machine: \"$om\" }
"
    if machine_has_node "$om"; then lat_targets+="      - targets: [\"$oh:9443\"]
        labels: { machine: \"$om\" }
"; fi
    if has_role "$om" pool; then pool_targets+="      - targets: [\"$oh:9443\"]
        labels: { machine: \"$om\" }
"; fi
  done
  local auth="    scheme: https
    basic_auth:
      username: prometheus
      password_file: /etc/prometheus/lataris-metrics.password"
  if [ "$(get ACME_CA)" = internal ]; then
    auth+="
    tls_config:
      ca_file: /etc/prometheus/lataris-ca.crt"
  fi
  if [ "$monitoring" -gt 0 ]; then
    [ -z "$node_targets" ] || jobs+="
  # The other machines, through their Caddy metrics sites.
  - job_name: node-remote
    metrics_path: /node
$auth
    static_configs:
${node_targets%$'\n'}
"
    [ -z "$lat_targets" ] || jobs+="
  - job_name: latarisd
    metrics_path: /latarisd
$auth
    static_configs:
${lat_targets%$'\n'}
"
    [ -z "$pool_targets" ] || jobs+="
  - job_name: pool
    metrics_path: /pool
$auth
    static_configs:
${pool_targets%$'\n'}
"
  else
    jobs="
  # MONITOR_SOURCES is empty in site.env: the other machines serve no metrics, so none are scraped."
  fi
  if machine_has_node "$m"; then
    jobs+="
  # This machine's own node.
  - job_name: latarisd-local
    static_configs:
      - targets: [\"$NODE_METRICS_UPSTREAM\"]
        labels: { machine: \"$m\" }"
  fi
  export PROM_REMOTE_JOBS="${jobs%$'\n'}"
  render prometheus/prometheus.yml "$dir/etc/prometheus/prometheus.yml"
  render prometheus/lataris.rules.yml "$dir/etc/prometheus/rules/lataris.rules.yml"

  if [ -n "$(get ALERT_EMAIL_TO)" ]; then
    need ALERT_EMAIL_FROM "needed with ALERT_EMAIL_TO"; need ALERT_SMTP_HOST "needed with ALERT_EMAIL_TO"
    AM_OPERATOR_CONFIG="    email_configs:
      - to: \"$(get ALERT_EMAIL_TO)\"
        from: \"$(get ALERT_EMAIL_FROM)\"
        smarthost: \"$(get ALERT_SMTP_HOST)\"
        require_tls: true
        send_resolved: true"
    if [ -n "$(get ALERT_SMTP_USER)" ]; then
      AM_OPERATOR_CONFIG+="
        auth_username: \"$(get ALERT_SMTP_USER)\"
        auth_password: \"@SMTP_PASSWORD@\""
    fi
  else
    AM_OPERATOR_CONFIG="    # ALERT_EMAIL_TO is empty in site.env: no notifications are sent."
  fi
  export AM_OPERATOR_CONFIG
  render prometheus/alertmanager.yml "$dir/etc/prometheus/alertmanager.yml"
}

mkdir -p "$out"
for m in "${machines_wanted[@]}"; do render_machine "$m"; done
